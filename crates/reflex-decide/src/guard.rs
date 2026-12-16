//! Strict reading of a decision model's answer.
//!
//! A tier 2 answer is advisory. What can come out of this module is bounded
//! by construction:
//!
//! - **It picks among the options given, or abstains.** A routine id comes
//!   only from the question's own list ([`IntentQuestion::routine_ids`]), so
//!   a model can never name a routine that was not offered.
//! - **It carries no risk and no action.** [`IntentChoice`], [`SlotChoice`]
//!   and [`ConfirmChoice`] hold an option and a probability. The risk of a
//!   chosen routine is read by the caller from the store, and every step
//!   still goes through the safety gate: an answer cannot lower risk or skip
//!   the gate, because it has nothing to lower it with.
//! - **A malformed answer is never repaired.** Wrong length, a NaN, a
//!   negative or a sum away from 1 is an error, which routes to tier 3.
//! - **Below the confidence floor it abstains,** and so does a tie for first.
//!   An abstention sends the request to tier 3.

use crate::logit::{MAX_OPTIONS, MIN_OPTIONS};
use crate::question::{IntentQuestion, CONFIRM_NO, CONFIRM_YES};
use reflex_types::{
    CancelToken, Clocks, DecideAnswer, DecideError, DecideQuestion, DecisionModel, RoutineId,
};
use std::time::Instant;

/// Default confidence floor: the default `accept` threshold of a routine
/// (`Thresholds::default()`). A **target**, not calibrated on labeled data.
pub const DEFAULT_MIN_CONFIDENCE: f32 = 0.85;

/// How far the probabilities may sum from 1.
pub const SUM_TOLERANCE: f32 = 1e-3;

/// Checks an answer against its question: one probability per option, each
/// finite and in `[0, 1]`, summing to 1 within [`SUM_TOLERANCE`].
pub fn validate_answer(question: &DecideQuestion, answer: &DecideAnswer) -> Result<(), String> {
    let n = question.options.len();
    if answer.probs.len() != n {
        return Err(format!(
            "{} probabilities for {n} options",
            answer.probs.len()
        ));
    }
    if let Some(p) = answer
        .probs
        .iter()
        .find(|p| !p.is_finite() || **p < 0.0 || **p > 1.0)
    {
        return Err(format!("probability {p} is not in [0, 1]"));
    }
    let sum: f32 = answer.probs.iter().sum();
    if (sum - 1.0).abs() > SUM_TOLERANCE {
        return Err(format!("probabilities sum to {sum}, not 1"));
    }
    Ok(())
}

fn validate_question(question: &DecideQuestion) -> Result<(), DecideError> {
    let n = question.options.len();
    if n < MIN_OPTIONS {
        return Err(DecideError::TooFewOptions);
    }
    if n > MAX_OPTIONS {
        return Err(DecideError::Runtime(format!(
            "a question has at most {MAX_OPTIONS} options, got {n}"
        )));
    }
    Ok(())
}

/// A [`DecisionModel`] that passes only well-formed questions to the model
/// and only valid answers back. Everything [`crate::load_tier2`] returns is
/// wrapped in one.
pub struct GuardedDecider {
    inner: Box<dyn DecisionModel>,
}

impl GuardedDecider {
    /// Guards `model`.
    pub fn new(model: impl DecisionModel + 'static) -> Self {
        GuardedDecider {
            inner: Box::new(model),
        }
    }

    /// Guards an already boxed model.
    pub fn from_box(inner: Box<dyn DecisionModel>) -> Self {
        GuardedDecider { inner }
    }
}

impl DecisionModel for GuardedDecider {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn decide(
        &self,
        question: &DecideQuestion,
        cancel: &CancelToken,
    ) -> Result<DecideAnswer, DecideError> {
        validate_question(question)?;
        if cancel.is_cancelled() {
            return Err(DecideError::Cancelled);
        }
        let answer = self.inner.decide(question, cancel)?;
        if cancel.is_cancelled() {
            return Err(DecideError::Cancelled);
        }
        validate_answer(question, &answer)
            .map_err(|e| DecideError::Runtime(format!("invalid answer: {e}")))?;
        Ok(answer)
    }
}

/// Why a decision abstained. Every abstention sends the request to tier 3.
#[derive(Debug, Clone, PartialEq)]
pub enum Abstain {
    /// The model chose "none of these".
    NoneOfThese {
        /// Its probability.
        prob: f32,
    },
    /// The best option is below the floor.
    BelowFloor {
        /// The best option.
        option: usize,
        /// Its probability.
        prob: f32,
        /// The floor.
        floor: f32,
    },
    /// Two options tie for first.
    Tie {
        /// The shared probability.
        prob: f32,
    },
    /// The answer did not fit the question.
    Invalid(String),
    /// The model failed or was cancelled.
    Failed(DecideError),
}

/// The best option, strictly: valid answer, no tie for first.
fn strict_best(
    question: &DecideQuestion,
    answer: Result<&DecideAnswer, &DecideError>,
) -> Result<(usize, f32), Abstain> {
    let answer = answer.map_err(|e| Abstain::Failed(e.clone()))?;
    validate_answer(question, answer).map_err(Abstain::Invalid)?;
    let (option, prob) = answer
        .best()
        .ok_or_else(|| Abstain::Invalid("empty answer".into()))?;
    let ties = answer.probs.iter().filter(|p| **p == prob).count();
    if ties > 1 {
        return Err(Abstain::Tie { prob });
    }
    Ok((option, prob))
}

/// The reading of an intent answer.
#[derive(Debug, Clone, PartialEq)]
pub enum IntentChoice {
    /// A routine from the question's shortlist, at or above the floor.
    Routine {
        /// The routine, taken from the question's list.
        id: RoutineId,
        /// Its probability.
        prob: f32,
    },
    /// No routine: tier 3.
    Abstain(Abstain),
}

/// Reads an intent answer. A routine comes out only when the best option is
/// one of the question's routines, has no tie, and reaches `floor`.
pub fn read_intent(
    q: &IntentQuestion,
    answer: Result<&DecideAnswer, &DecideError>,
    floor: f32,
) -> IntentChoice {
    let (option, prob) = match strict_best(&q.question, answer) {
        Ok(b) => b,
        Err(a) => return IntentChoice::Abstain(a),
    };
    if option == q.none_index {
        return IntentChoice::Abstain(Abstain::NoneOfThese { prob });
    }
    let Some(id) = q.routine_at(option) else {
        return IntentChoice::Abstain(Abstain::Invalid(format!(
            "option {option} is not a routine of the question"
        )));
    };
    if prob < floor {
        return IntentChoice::Abstain(Abstain::BelowFloor {
            option,
            prob,
            floor,
        });
    }
    IntentChoice::Routine {
        id: id.clone(),
        prob,
    }
}

/// The reading of a slot answer.
#[derive(Debug, Clone, PartialEq)]
pub enum SlotChoice {
    /// A candidate, by its index in the question's options.
    Candidate {
        /// Index into the candidates.
        index: usize,
        /// Its probability.
        prob: f32,
    },
    /// No candidate: ask the user or go to tier 3.
    Abstain(Abstain),
}

/// Reads a slot answer: a candidate only at or above `floor`, with no tie.
pub fn read_slot(
    question: &DecideQuestion,
    answer: Result<&DecideAnswer, &DecideError>,
    floor: f32,
) -> SlotChoice {
    match strict_best(question, answer) {
        Ok((index, prob)) if prob >= floor => SlotChoice::Candidate { index, prob },
        Ok((option, prob)) => SlotChoice::Abstain(Abstain::BelowFloor {
            option,
            prob,
            floor,
        }),
        Err(a) => SlotChoice::Abstain(a),
    }
}

/// The reading of a confirmation answer.
#[derive(Debug, Clone, PartialEq)]
pub enum ConfirmChoice {
    /// Yes at or above the floor: the match stands. The gate still runs.
    Yes {
        /// Probability of yes.
        prob: f32,
    },
    /// No at or above the floor: the match is dropped.
    No {
        /// Probability of no.
        prob: f32,
    },
    /// Neither is sure: treated like no by the caller (tier 3).
    Abstain(Abstain),
}

impl ConfirmChoice {
    /// True only for a sure yes.
    pub fn is_yes(&self) -> bool {
        matches!(self, ConfirmChoice::Yes { .. })
    }
}

/// Reads a confirmation answer (options yes, no).
pub fn read_confirm(
    question: &DecideQuestion,
    answer: Result<&DecideAnswer, &DecideError>,
    floor: f32,
) -> ConfirmChoice {
    if question.options.len() != 2 {
        return ConfirmChoice::Abstain(Abstain::Invalid(
            "a confirmation has exactly two options".into(),
        ));
    }
    match strict_best(question, answer) {
        Ok((CONFIRM_YES, prob)) if prob >= floor => ConfirmChoice::Yes { prob },
        Ok((CONFIRM_NO, prob)) if prob >= floor => ConfirmChoice::No { prob },
        Ok((option, prob)) => ConfirmChoice::Abstain(Abstain::BelowFloor {
            option,
            prob,
            floor,
        }),
        Err(a) => ConfirmChoice::Abstain(a),
    }
}

/// An answer with the time the model took.
#[derive(Debug, Clone, PartialEq)]
pub struct Timed {
    /// The answer.
    pub answer: Result<DecideAnswer, DecideError>,
    /// Wall time of the `decide` call, in microseconds (monotonic clock).
    pub inference_us: u64,
}

impl Timed {
    /// The clocks of this decision: only `inference_us` is set. Tier 2 is
    /// local, so there is no transport; observation and dispatch belong to
    /// the caller.
    pub fn clocks(&self) -> Clocks {
        Clocks {
            inference_us: Some(self.inference_us),
            ..Clocks::default()
        }
    }
}

/// Asks `model` and times the call.
pub fn decide_timed(
    model: &dyn DecisionModel,
    question: &DecideQuestion,
    cancel: &CancelToken,
) -> Timed {
    let start = Instant::now();
    let answer = model.decide(question, cancel);
    let inference_us = u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX);
    Timed {
        answer,
        inference_us,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::question::{confirm_question, intent_question, slot_question};
    use crate::shortlist::tests::routine;
    use crate::FakeDecider;
    use reflex_types::{DecideContext, DecideKind};
    use std::time::Duration;

    fn answer(probs: &[f32]) -> DecideAnswer {
        DecideAnswer {
            probs: probs.to_vec(),
        }
    }

    fn intent() -> IntentQuestion {
        let a = routine("slack.open", &["open slack"]);
        let b = routine("slack.close", &["close slack"]);
        intent_question("open slack", &[&a, &b], &DecideContext::default())
    }

    #[test]
    fn validation_rejects_every_malformed_answer() {
        let q = intent().question;
        assert!(validate_answer(&q, &answer(&[0.9, 0.05, 0.05])).is_ok());
        for bad in [
            vec![0.5, 0.5],
            vec![0.5, 0.25, 0.25, 0.0],
            vec![f32::NAN, 0.5, 0.5],
            vec![f32::INFINITY, 0.0, 0.0],
            vec![1.5, -0.25, -0.25],
            vec![0.9, 0.9, 0.9],
            vec![0.1, 0.1, 0.1],
        ] {
            assert!(validate_answer(&q, &answer(&bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_routine_comes_only_from_the_shortlist() {
        let q = intent();
        // Every possible winning option: a routine of the list or nothing.
        for i in 0..q.question.options.len() {
            let mut p = vec![0.01; q.question.options.len()];
            p[i] = 1.0 - 0.01 * (p.len() - 1) as f32;
            match read_intent(&q, Ok(&answer(&p)), 0.5) {
                IntentChoice::Routine { id, .. } => assert!(q.routine_ids.contains(&id)),
                IntentChoice::Abstain(Abstain::NoneOfThese { .. }) => {
                    assert_eq!(i, q.none_index)
                }
                other => panic!("{other:?}"),
            }
        }
        // An answer longer than the options cannot point past them.
        assert!(matches!(
            read_intent(&q, Ok(&answer(&[0.0, 0.0, 0.0, 1.0])), 0.5),
            IntentChoice::Abstain(Abstain::Invalid(_))
        ));
    }

    #[test]
    fn floor_tie_and_errors_abstain() {
        let q = intent();
        assert_eq!(
            read_intent(&q, Ok(&answer(&[0.9, 0.05, 0.05])), 0.85),
            IntentChoice::Routine {
                id: "slack.open".into(),
                prob: 0.9
            }
        );
        assert!(matches!(
            read_intent(&q, Ok(&answer(&[0.8, 0.1, 0.1])), 0.85),
            IntentChoice::Abstain(Abstain::BelowFloor { option: 0, .. })
        ));
        assert!(matches!(
            read_intent(&q, Ok(&answer(&[0.45, 0.45, 0.1])), 0.0),
            IntentChoice::Abstain(Abstain::Tie { .. })
        ));
        assert!(matches!(
            read_intent(&q, Err(&DecideError::Cancelled), 0.0),
            IntentChoice::Abstain(Abstain::Failed(DecideError::Cancelled))
        ));
        // "None of these" abstains however sure.
        assert!(matches!(
            read_intent(&q, Ok(&answer(&[0.0, 0.0, 1.0])), 0.85),
            IntentChoice::Abstain(Abstain::NoneOfThese { .. })
        ));
    }

    #[test]
    fn slot_and_confirm_readings() {
        let sq = slot_question(
            "message jack",
            "contact",
            &["Jack Smith", "Jack Jones"],
            &DecideContext::default(),
        );
        assert_eq!(
            read_slot(&sq, Ok(&answer(&[0.1, 0.9])), 0.85),
            SlotChoice::Candidate {
                index: 1,
                prob: 0.9
            }
        );
        assert!(matches!(
            read_slot(&sq, Ok(&answer(&[0.4, 0.6])), 0.85),
            SlotChoice::Abstain(Abstain::BelowFloor { .. })
        ));

        let cq = confirm_question(
            "open slack",
            "open slack",
            &[],
            &[],
            &DecideContext::default(),
        );
        assert!(read_confirm(&cq, Ok(&answer(&[0.95, 0.05])), 0.85).is_yes());
        assert!(matches!(
            read_confirm(&cq, Ok(&answer(&[0.05, 0.95])), 0.85),
            ConfirmChoice::No { .. }
        ));
        let shaky = read_confirm(&cq, Ok(&answer(&[0.6, 0.4])), 0.85);
        assert!(!shaky.is_yes());
        assert!(matches!(shaky, ConfirmChoice::Abstain(_)));
    }

    struct Broken(Vec<f32>);
    impl DecisionModel for Broken {
        fn name(&self) -> &str {
            "broken"
        }
        fn decide(&self, _: &DecideQuestion, _: &CancelToken) -> Result<DecideAnswer, DecideError> {
            Ok(answer(&self.0))
        }
    }

    #[test]
    fn the_guard_turns_bad_answers_into_errors() {
        let q = intent().question;
        let c = CancelToken::new();
        let ok = GuardedDecider::new(Broken(vec![0.9, 0.05, 0.05]));
        assert!(ok.decide(&q, &c).is_ok());
        assert_eq!(ok.name(), "broken");
        for bad in [
            vec![0.9, 0.1],
            vec![0.9, 0.9, 0.9],
            vec![f32::NAN, 0.5, 0.5],
        ] {
            let g = GuardedDecider::new(Broken(bad));
            assert!(
                matches!(g.decide(&q, &c), Err(DecideError::Runtime(m)) if m.starts_with("invalid answer")),
            );
        }
        let one = DecideQuestion {
            kind: DecideKind::Slot,
            question: "?".into(),
            options: vec!["only".into()],
            context: DecideContext::default(),
        };
        assert_eq!(ok.decide(&one, &c), Err(DecideError::TooFewOptions));
        c.cancel();
        assert_eq!(ok.decide(&q, &c), Err(DecideError::Cancelled));
    }

    #[test]
    fn timing_fills_only_the_inference_clock() {
        let q = intent().question;
        let model = FakeDecider::new().with_delay(Duration::from_millis(2));
        let t = decide_timed(&model, &q, &CancelToken::new());
        assert!(t.answer.is_ok());
        assert!(t.inference_us >= 2_000, "{}", t.inference_us);
        let clocks = t.clocks();
        assert_eq!(clocks.inference_us, Some(t.inference_us));
        assert_eq!(clocks.transport_us, None);
        assert_eq!(clocks.observation_us, None);
        assert_eq!(clocks.dispatch_us, None);
    }
}
