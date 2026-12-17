//! A deterministic decision model for tests.

use crate::embed::words;
use crate::logit::softmax;
use crate::question::NONE_OF_THESE;
use reflex_types::{
    tokens, CancelToken, DecideAnswer, DecideError, DecideKind, DecideQuestion, DecisionModel,
    Token,
};
use std::collections::HashMap;
use std::time::{Duration, Instant};

type DecideFn = dyn Fn(&DecideQuestion) -> Result<DecideAnswer, DecideError> + Send + Sync;

/// A deterministic [`DecisionModel`] that stands in for the real one in tests.
///
/// By default it answers with a keyword-overlap heuristic that understands
/// the questions built by [`crate::question`]:
///
/// - Intent: a routine wins when its trigger words are all in the request,
///   otherwise "none of these" wins. A negated request ("don't", "do not",
///   "never", "stop") or one holding the opposite verb ("close" for "open")
///   gives "none of these".
/// - Slot: the candidate sharing the most words with the request wins, with
///   a smaller bonus for a candidate named in the screen text.
/// - Confirm: yes when the trigger words are in the request and it is not
///   negated, not an opposite and not a listed negative example.
///
/// Answers can be scripted per question kind or replaced by a closure. A
/// delay can be added to test racing and cancellation; it polls the cancel
/// token every millisecond.
pub struct FakeDecider {
    name: String,
    per_kind: HashMap<DecideKind, Vec<f32>>,
    script: Option<Box<DecideFn>>,
    delay: Duration,
}

impl Default for FakeDecider {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeDecider {
    /// Scale applied to scores before the softmax.
    const SHARPNESS: f32 = 10.0;
    /// Coverage a trigger needs to beat "none of these".
    const MATCH_BAR: f32 = 0.75;

    /// The keyword-overlap fake.
    pub fn new() -> Self {
        FakeDecider {
            name: "fake-decider".into(),
            per_kind: HashMap::new(),
            script: None,
            delay: Duration::ZERO,
        }
    }

    /// Every question is answered by `f`.
    pub fn from_fn(
        f: impl Fn(&DecideQuestion) -> Result<DecideAnswer, DecideError> + Send + Sync + 'static,
    ) -> Self {
        FakeDecider {
            script: Some(Box::new(f)),
            ..Self::new()
        }
    }

    /// Questions of `kind` get exactly `probs`. Other kinds keep the default
    /// heuristic. A question whose option count differs from `probs` gets a
    /// runtime error.
    pub fn with_answer(mut self, kind: DecideKind, probs: Vec<f32>) -> Self {
        self.per_kind.insert(kind, probs);
        self
    }

    /// Every answer takes at least `delay`, unless cancelled first.
    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    /// Renames the model, for benchmark reports.
    pub fn named(mut self, name: &str) -> Self {
        self.name = name.to_owned();
        self
    }

    fn wait(&self, cancel: &CancelToken) -> Result<(), DecideError> {
        let start = Instant::now();
        while start.elapsed() < self.delay {
            if cancel.is_cancelled() {
                return Err(DecideError::Cancelled);
            }
            // Saturating: the delay may have run out since the check above.
            let left = self.delay.saturating_sub(start.elapsed());
            std::thread::sleep(Duration::from_millis(1).min(left));
        }
        Ok(())
    }
}

impl DecisionModel for FakeDecider {
    fn name(&self) -> &str {
        &self.name
    }

    fn decide(
        &self,
        question: &DecideQuestion,
        cancel: &CancelToken,
    ) -> Result<DecideAnswer, DecideError> {
        if cancel.is_cancelled() {
            return Err(DecideError::Cancelled);
        }
        if question.options.len() < 2 {
            return Err(DecideError::TooFewOptions);
        }
        self.wait(cancel)?;
        if let Some(f) = &self.script {
            return f(question);
        }
        if let Some(probs) = self.per_kind.get(&question.kind) {
            if probs.len() != question.options.len() {
                return Err(DecideError::Runtime(format!(
                    "scripted answer has {} probabilities for {} options",
                    probs.len(),
                    question.options.len()
                )));
            }
            return Ok(DecideAnswer {
                probs: probs.clone(),
            });
        }
        Ok(heuristic(question))
    }
}

const STOPWORDS: &[&str] = &[
    "a", "an", "the", "to", "in", "of", "for", "my", "me", "please", "can", "you", "could",
    "would", "i", "it", "and", "with", "from", "at", "now", "just", "that", "this",
];
/// Negation words. "do not" is caught by "not". "stop" counts as negation, so
/// the fake cannot tell "stop the music" from a negated request: a known
/// limit of a keyword heuristic.
const NEGATIONS: &[&str] = &["don't", "dont", "never", "stop", "not"];
const OPPOSITES: &[(&str, &str)] = &[
    ("open", "close"),
    ("open", "quit"),
    ("launch", "quit"),
    ("launch", "close"),
    ("mute", "unmute"),
    ("start", "stop"),
    ("show", "hide"),
    ("enable", "disable"),
    ("lock", "unlock"),
    ("up", "down"),
    ("on", "off"),
    ("play", "pause"),
    ("pin", "unpin"),
    ("follow", "unfollow"),
    ("archive", "unarchive"),
];

/// True when the request is negated.
fn negated(request: &str) -> bool {
    words(request)
        .iter()
        .any(|w| NEGATIONS.contains(&w.as_str()))
}

fn content(ws: Vec<String>) -> Vec<String> {
    ws.into_iter()
        .filter(|w| !STOPWORDS.contains(&w.as_str()) && !NEGATIONS.contains(&w.as_str()))
        .collect()
}

/// Content words of a trigger template, placeholders dropped.
fn trigger_words(trigger: &str) -> Vec<String> {
    let literal: String = match tokens(trigger) {
        Ok(toks) => toks
            .into_iter()
            .map(|t| match t {
                Token::Lit(l) => l,
                Token::Slot { .. } => " ".to_owned(),
            })
            .collect(),
        Err(_) => trigger.to_owned(),
    };
    content(words(&literal))
}

fn opposite_of(w: &str) -> Vec<&'static str> {
    OPPOSITES
        .iter()
        .filter_map(|(a, b)| {
            if *a == w {
                Some(*b)
            } else if *b == w {
                Some(*a)
            } else {
                None
            }
        })
        .collect()
}

/// Share of the trigger's words found in the request, zero when the request
/// holds the opposite of one of them instead.
fn coverage(trigger: &str, request_words: &[String]) -> f32 {
    let tw = trigger_words(trigger);
    if tw.is_empty() {
        return 0.0;
    }
    let has = |w: &str| request_words.iter().any(|r| r == w);
    for w in &tw {
        if !has(w) && opposite_of(w).iter().any(|o| has(o)) {
            return 0.0;
        }
    }
    tw.iter().filter(|w| has(w)).count() as f32 / tw.len() as f32
}

/// The quoted strings of a text, or the whole text when it has none.
fn quoted(text: &str) -> Vec<String> {
    let parts: Vec<String> = text
        .split('"')
        .skip(1)
        .step_by(2)
        .map(str::to_owned)
        .collect();
    if parts.is_empty() {
        vec![text.to_owned()]
    } else {
        parts
    }
}

fn line_after<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.lines()
        .find_map(|l| l.trim().strip_prefix(prefix).map(str::trim))
}

fn heuristic(q: &DecideQuestion) -> DecideAnswer {
    let request = &q.context.request;
    let rw = content(words(request));
    let neg = negated(request);
    let scores: Vec<f32> = match q.kind {
        DecideKind::Intent => q
            .options
            .iter()
            .map(|o| {
                if o.trim().eq_ignore_ascii_case(NONE_OF_THESE) {
                    FakeDecider::MATCH_BAR
                } else if neg {
                    0.0
                } else {
                    quoted(o)
                        .iter()
                        .map(|t| coverage(t, &rw))
                        .fold(0.0, f32::max)
                }
            })
            .collect(),
        DecideKind::Slot => {
            let tree = q
                .context
                .tree_text
                .as_deref()
                .unwrap_or_default()
                .to_lowercase();
            q.options
                .iter()
                .map(|o| {
                    let cw = content(words(o));
                    let overlap = cw.iter().filter(|w| rw.contains(w)).count() as f32;
                    let on_screen = if !tree.is_empty() && tree.contains(&o.to_lowercase()) {
                        0.5
                    } else {
                        0.0
                    };
                    (overlap + on_screen) / 2.0
                })
                .collect()
        }
        DecideKind::Confirm => {
            let trigger = line_after(&q.question, "Trigger:")
                .map(quoted)
                .and_then(|v| v.into_iter().next())
                .unwrap_or_default();
            let listed = |prefix: &str| {
                line_after(&q.question, prefix)
                    .map(quoted)
                    .unwrap_or_default()
            };
            let counter: Vec<String> = listed("Not a match (negative examples):")
                .into_iter()
                .chain(listed("Opposite meaning (not a match):"))
                .collect();
            let hits_counter = counter.iter().any(|c| {
                // A negative example matches only with its negation too.
                let c_neg = negated(c);
                c_neg == neg && coverage(c, &rw) >= 1.0
            });
            let yes = if neg || hits_counter {
                0.0
            } else {
                coverage(&trigger, &rw)
            };
            // Yes beats no when the trigger is covered past the bar.
            let mut v = vec![yes, FakeDecider::MATCH_BAR];
            v.resize(q.options.len(), f32::NEG_INFINITY);
            v
        }
    };
    let logits: Vec<f32> = scores.iter().map(|s| s * FakeDecider::SHARPNESS).collect();
    DecideAnswer {
        probs: softmax(&logits, 1.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::question::{confirm_question, intent_question, slot_question, CONFIRM_YES};
    use crate::shortlist::tests::routine;
    use reflex_types::DecideContext;

    fn best(d: &FakeDecider, q: &DecideQuestion) -> usize {
        d.decide(q, &CancelToken::new()).unwrap().best().unwrap().0
    }

    #[test]
    fn scripted_answers_per_kind_and_closure() {
        let d = FakeDecider::new().with_answer(DecideKind::Slot, vec![0.2, 0.8]);
        let q = slot_question("x", "s", &["a", "b"], &DecideContext::default());
        assert_eq!(
            d.decide(&q, &CancelToken::new()).unwrap().probs,
            vec![0.2, 0.8]
        );
        let q3 = slot_question("x", "s", &["a", "b", "c"], &DecideContext::default());
        assert!(matches!(
            d.decide(&q3, &CancelToken::new()),
            Err(DecideError::Runtime(_))
        ));

        let d = FakeDecider::from_fn(|q| {
            let mut probs = vec![0.0; q.options.len()];
            probs[q.options.len() - 1] = 1.0;
            Ok(DecideAnswer { probs })
        })
        .named("last");
        assert_eq!(d.name(), "last");
        assert_eq!(best(&d, &q3), 2);
    }

    #[test]
    fn intent_heuristic_and_negation() {
        let open = routine("slack.open", &["open slack"]);
        let close = routine("slack.close", &["close slack"]);
        let dm = routine("slack.dm", &["message {person} on slack"]);
        let d = FakeDecider::new();
        let c = DecideContext::default();
        let ask = |text: &str| {
            let q = intent_question(text, &[&open, &close, &dm], &c);
            (best(&d, &q.question), q.none_index)
        };
        assert_eq!(ask("open slack").0, 0);
        assert_eq!(ask("close slack").0, 1);
        assert_eq!(ask("message Jack on slack").0, 2);
        for negated in [
            "don't message Jack on slack",
            "do not open slack",
            "never open slack",
            "stop messaging jack on slack",
            "Don’t close slack",
        ] {
            let (got, none) = ask(negated);
            assert_eq!(got, none, "{negated}");
        }
        assert_eq!(ask("what's the weather").0, ask("x").1);
    }

    #[test]
    fn confirm_heuristic_handles_opposites_and_negatives() {
        let d = FakeDecider::new();
        let c = DecideContext::default();
        let confirm = |req: &str| {
            let q = confirm_question(
                req,
                "message {person} on slack",
                &[
                    "don't message {person}".into(),
                    "read messages from {person}".into(),
                ],
                &["close slack".into()],
                &c,
            );
            best(&d, &q) == CONFIRM_YES
        };
        assert!(confirm("message jack on slack"));
        assert!(!confirm("don't message jack on slack"));
        assert!(!confirm("read messages from jack"));
        assert!(!confirm("close slack"));

        let q = confirm_question("close slack", "open slack", &[], &[], &c);
        assert_ne!(best(&d, &q), CONFIRM_YES);
        let q = confirm_question("open slack", "open slack", &[], &[], &c);
        assert_eq!(best(&d, &q), CONFIRM_YES);
    }

    #[test]
    fn slot_heuristic_uses_request_then_screen() {
        let d = FakeDecider::new();
        let q = slot_question(
            "message jack from accounting",
            "person",
            &["Jack Smith (Design)", "Jack Jones (Accounting)"],
            &DecideContext::default(),
        );
        assert_eq!(best(&d, &q), 1);
        let q = slot_question(
            "reply to jack",
            "person",
            &["Jack Smith", "Jack Jones"],
            &DecideContext {
                tree_text: Some("Window: Fixture - Jack Jones".into()),
                ..Default::default()
            },
        );
        assert_eq!(best(&d, &q), 1);
    }

    #[test]
    fn cancellation_and_delay() {
        let q = slot_question("x", "s", &["a", "b"], &DecideContext::default());
        let c = CancelToken::new();
        c.cancel();
        assert_eq!(
            FakeDecider::new().decide(&q, &c),
            Err(DecideError::Cancelled)
        );

        // A wait that ran its whole delay answers instead of reporting the
        // cancel, so `Cancelled` alone shows the wait was cut short; the
        // delay is long enough that no stall reaches it.
        let delay = Duration::from_secs(3600);
        let d = FakeDecider::new().with_delay(delay);
        let c = CancelToken::new();
        let c2 = c.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            c2.cancel();
        });
        let start = Instant::now();
        assert_eq!(d.decide(&q, &c), Err(DecideError::Cancelled));
        assert!(start.elapsed() < delay);
        t.join().unwrap();
    }

    #[test]
    fn too_few_options() {
        let q = slot_question("x", "s", &["a"], &DecideContext::default());
        assert_eq!(
            FakeDecider::new().decide(&q, &CancelToken::new()),
            Err(DecideError::TooFewOptions)
        );
    }
}
