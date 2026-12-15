//! Embedding shortlist of routine candidates.

use crate::embed::cosine;
use crate::frame::verb_in_frame;
use reflex_types::{tokens, DecideError, Embedder, Routine, RoutineId, Token, VerbFrame};

/// The word a slot placeholder is replaced with before a trigger is embedded.
///
/// `message {person} on slack` is embedded as `message someone on slack`, so
/// the placeholder's name (`person`) does not count as a word the user said.
pub const SLOT_TOKEN: &str = "someone";

/// One ranked routine.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    /// The routine.
    pub id: RoutineId,
    /// Best cosine similarity of the text with any of its triggers.
    pub score: f32,
    /// Index, in the routine's `triggers`, of the trigger that scored best.
    pub trigger: usize,
}

struct Entry {
    id: RoutineId,
    verb: Option<String>,
    vectors: Vec<Vec<f32>>,
}

/// Ranks routines by how close a text is to their triggers in embedding space.
///
/// A shortlist only ranks. It cannot fire a routine and must never be used to
/// decide one: "open Slack" and "close Slack" are near neighbours in
/// embedding space, as are "message Jack" and "don't message Jack". The top
/// candidates go to the decision model as an intent question, which has a
/// "none of these" option and is told about negation and opposites.
///
/// Each trigger is embedded once, when the shortlist is built. Call
/// [`Shortlist::rebuild`] when the routines change.
pub struct Shortlist<E: Embedder> {
    embedder: E,
    entries: Vec<Entry>,
}

impl<E: Embedder> Shortlist<E> {
    /// Embeds every trigger of every routine once.
    pub fn build(embedder: E, routines: &[Routine]) -> Result<Self, DecideError> {
        let mut s = Shortlist {
            embedder,
            entries: Vec::new(),
        };
        s.rebuild(routines)?;
        Ok(s)
    }

    /// Replaces the routines. On error the previous routines are kept.
    pub fn rebuild(&mut self, routines: &[Routine]) -> Result<(), DecideError> {
        let mut entries = Vec::with_capacity(routines.len());
        for r in routines {
            let vectors = r
                .triggers
                .iter()
                .map(|t| self.embedder.embed(&neutral_trigger(t)))
                .collect::<Result<Vec<_>, _>>()?;
            entries.push(Entry {
                id: r.id.clone(),
                verb: r.verb.clone(),
                vectors,
            });
        }
        self.entries = entries;
        Ok(())
    }

    /// Number of routines.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when there is no routine.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The embedder in use.
    pub fn embedder(&self) -> &E {
        &self.embedder
    }

    /// The `k` routines whose best trigger is closest to `text`, best first.
    ///
    /// `k` is clamped to the number of routines. Ties keep the order the
    /// routines were given in. A routine with no trigger scores -1.
    pub fn top_k(&self, text: &str, k: usize) -> Result<Vec<Candidate>, DecideError> {
        self.top_k_in(text, k, None)
    }

    /// [`Shortlist::top_k`] among the routines of a verb frame only
    /// (amendment 2): a routine is kept when its `verb` names the frame.
    /// `k` is clamped to the number of routines kept. With no frame this is
    /// [`Shortlist::top_k`]. An empty result means no routine fits the
    /// frame: the caller falls back to the unrestricted shortlist (see
    /// [`crate::frame`]).
    pub fn top_k_in(
        &self,
        text: &str,
        k: usize,
        frame: Option<&VerbFrame>,
    ) -> Result<Vec<Candidate>, DecideError> {
        let q = self.embedder.embed(text)?;
        let entries: Vec<&Entry> = self
            .entries
            .iter()
            .filter(|e| frame.is_none_or(|f| verb_in_frame(e.verb.as_deref(), f)))
            .collect();
        let mut all: Vec<Candidate> = entries
            .iter()
            .map(|e| {
                let (trigger, score) = e
                    .vectors
                    .iter()
                    .map(|v| cosine(&q, v))
                    .enumerate()
                    .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)))
                    .unwrap_or((0, -1.0));
                Candidate {
                    id: e.id.clone(),
                    score,
                    trigger,
                }
            })
            .collect();
        // Stable sort: equal scores keep routine order.
        all.sort_by(|a, b| b.score.total_cmp(&a.score));
        all.truncate(k.min(entries.len()));
        Ok(all)
    }
}

/// The trigger with every `{slot}` placeholder replaced by [`SLOT_TOKEN`].
/// A malformed template keeps its words and loses its braces.
pub(crate) fn neutral_trigger(trigger: &str) -> String {
    match tokens(trigger) {
        Ok(toks) => toks
            .into_iter()
            .map(|t| match t {
                Token::Lit(l) => l,
                Token::Slot { .. } => SLOT_TOKEN.to_owned(),
            })
            .collect(),
        Err(_) => trigger.replace(['{', '}'], " "),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::HashEmbedder;
    use reflex_types::{Route, Routine};

    pub(crate) fn routine(id: &str, triggers: &[&str]) -> Routine {
        Routine {
            id: id.into(),
            triggers: triggers.iter().map(|s| s.to_string()).collect(),
            negatives: vec![],
            opposites: vec![],
            slots: Default::default(),
            reversible: true,
            routes: vec![Route::Ui { steps: vec![] }],
            stats: Default::default(),
            valid_for: None,
            source: Default::default(),
            status: Default::default(),
            thresholds: Default::default(),
            promotion: Default::default(),
            goal: None,
            verb: None,
        }
    }

    fn catalog() -> Vec<Routine> {
        vec![
            routine("slack.open", &["open slack", "launch slack"]),
            routine("slack.close", &["close slack", "quit slack"]),
            routine("slack.dm", &["message {person} on slack", "dm {person}"]),
            routine("system.mute", &["mute the sound", "mute audio"]),
            routine("page.scroll_down", &["scroll down", "page down"]),
            routine("safari.search", &["search the web for {query}"]),
        ]
    }

    fn ids(c: &[Candidate]) -> Vec<&str> {
        c.iter().map(|c| c.id.as_str()).collect()
    }

    #[test]
    fn ranks_best_first() {
        let s = Shortlist::build(HashEmbedder::default(), &catalog()).unwrap();
        let top = s.top_k("scroll down a bit", 3).unwrap();
        assert_eq!(top[0].id.as_str(), "page.scroll_down");
        assert_eq!(top[0].trigger, 0);
        assert!(top.windows(2).all(|w| w[0].score >= w[1].score));
        let top = s.top_k("please quit slack", 2).unwrap();
        assert_eq!(top[0].id.as_str(), "slack.close");
        assert_eq!(top[0].trigger, 1);
    }

    #[test]
    fn k_is_clamped() {
        let s = Shortlist::build(HashEmbedder::default(), &catalog()).unwrap();
        assert_eq!(s.top_k("open slack", 100).unwrap().len(), 6);
        assert_eq!(s.top_k("open slack", 0).unwrap().len(), 0);
        let empty = Shortlist::build(HashEmbedder::default(), &[]).unwrap();
        assert!(empty.is_empty());
        assert!(empty.top_k("open slack", 5).unwrap().is_empty());
    }

    #[test]
    fn placeholders_are_neutralized() {
        assert_eq!(
            neutral_trigger("message {person} on slack"),
            "message someone on slack"
        );
        assert_eq!(neutral_trigger("dm {person.name}"), "dm someone");
        assert_eq!(neutral_trigger("open {app"), "open  app");
        // The slot name is not a word the user said: a request containing
        // "person" must not be pulled towards the DM routine by it.
        let s = Shortlist::build(
            HashEmbedder::default(),
            &[
                routine("a.dm", &["dm {person}"]),
                routine("b.person", &["show person details"]),
            ],
        )
        .unwrap();
        let top = s.top_k("show the person", 2).unwrap();
        assert_eq!(top[0].id.as_str(), "b.person");
        // And a real name still lands on the DM routine.
        let s = Shortlist::build(HashEmbedder::default(), &catalog()).unwrap();
        let top = s.top_k("message Maria on slack", 1).unwrap();
        assert_eq!(top[0].id.as_str(), "slack.dm");
    }

    /// The reason the shortlist must never fire anything: a request and its
    /// opposite land on the same candidates.
    #[test]
    fn open_and_close_are_neighbours() {
        let s = Shortlist::build(HashEmbedder::default(), &catalog()).unwrap();
        for request in ["open slack", "close slack"] {
            let top = s.top_k(request, 2).unwrap();
            let got = ids(&top);
            assert!(got.contains(&"slack.open"), "{request}: {got:?}");
            assert!(got.contains(&"slack.close"), "{request}: {got:?}");
        }
        // Negation does not move the ranking either.
        let a = s.top_k("message jack on slack", 1).unwrap();
        let b = s.top_k("don't message jack on slack", 1).unwrap();
        assert_eq!(a[0].id, b[0].id);
    }

    #[test]
    fn rebuild_replaces_routines() {
        let mut s = Shortlist::build(HashEmbedder::default(), &catalog()).unwrap();
        s.rebuild(&[routine("finder.open", &["open finder"])])
            .unwrap();
        assert_eq!(s.len(), 1);
        assert_eq!(
            s.top_k("open slack", 5).unwrap()[0].id.as_str(),
            "finder.open"
        );
    }

    #[test]
    fn top_k_in_keeps_only_the_frame() {
        let mut cat = catalog();
        for r in &mut cat {
            r.verb = match r.id.as_str() {
                "slack.open" => Some("open".into()),
                "slack.close" => Some("close".into()),
                "slack.dm" => Some("message".into()),
                _ => None,
            };
        }
        let s = Shortlist::build(HashEmbedder::default(), &cat).unwrap();
        let close = VerbFrame {
            verb: "close".into(),
            aliases: vec!["shut".into()],
            objects: vec![reflex_types::ObjectType::App],
            required_slots: vec![],
            risk: reflex_types::RiskClass::Reversible,
        };
        let top = s.top_k_in("close slack", 5, Some(&close)).unwrap();
        assert_eq!(ids(&top), vec!["slack.close"]);
        // The open/close neighbour is gone under the frame, and back without it.
        assert_eq!(
            s.top_k_in("close slack", 2, None).unwrap(),
            s.top_k("close slack", 2).unwrap()
        );
        let play = VerbFrame {
            verb: "play".into(),
            ..close.clone()
        };
        assert!(s
            .top_k_in("close slack", 5, Some(&play))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn routine_without_trigger_ranks_last() {
        let s = Shortlist::build(
            HashEmbedder::default(),
            &[routine("empty", &[]), routine("x", &["zzz qqq"])],
        )
        .unwrap();
        let top = s.top_k("open slack", 2).unwrap();
        assert_eq!(top[1].id.as_str(), "empty");
        assert_eq!(top[1].score, -1.0);
    }
}
