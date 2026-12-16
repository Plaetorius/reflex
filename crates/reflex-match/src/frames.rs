//! Verb frames (amendment 2): the leading verb of a request selects a frame
//! that says which kinds of object may follow, which slots are required and
//! how risky the verb is.
//!
//! After the verb, fuzzy and phonetic matching and the tier 2 shortlist are
//! restricted to candidates of the frame's object types. A frame never lowers
//! risk: a routine marked irreversible stays irreversible under a reversible
//! verb, and a routine tied to an irreversible frame is irreversible even if
//! it says `reversible: true`.

use crate::normalize::{fold_numbers, raw_words};
use reflex_types::{ObjectType, RiskClass, Routine, SlotType, VerbFrame};

fn frame(
    verb: &str,
    aliases: &[&str],
    objects: &[ObjectType],
    required: &[&str],
    risk: RiskClass,
) -> VerbFrame {
    VerbFrame {
        verb: verb.to_owned(),
        aliases: aliases.iter().map(|a| (*a).to_owned()).collect(),
        objects: objects.to_vec(),
        required_slots: required.iter().map(|s| (*s).to_owned()).collect(),
        risk,
    }
}

/// The frames shipped with Reflex.
///
/// `open` takes an app, conversation, tab, file, folder, URL or settings
/// pane. `message`, `send`, `reply`, `delete`, `pay` and `post` are
/// irreversible: sending a message cannot be taken back.
pub fn default_frames() -> Vec<VerbFrame> {
    use ObjectType::*;
    use RiskClass::*;
    vec![
        frame(
            "open",
            &["launch", "bring up", "start", "open up"],
            &[App, Conversation, Tab, File, Folder, Url, SettingsPane],
            &["object"],
            Reversible,
        ),
        frame(
            "show",
            &["display", "check"],
            &[App, Window, File, Folder, Conversation, SettingsPane, Media],
            &["object"],
            Reversible,
        ),
        frame(
            "switch to",
            &["go to", "go back to", "change to", "jump to"],
            &[App, Window, Tab, Conversation],
            &["object"],
            Reversible,
        ),
        frame(
            "close",
            // Not "shut": "shut down" is system shutdown wording, never
            // closing or quitting an app.
            &["dismiss"],
            &[App, Window, Tab, File, Conversation],
            &["object"],
            Reversible,
        ),
        frame("quit", &["exit"], &[App], &["object"], Reversible),
        frame(
            "search",
            &["look up", "google", "search for"],
            &[Text],
            &["query"],
            Reversible,
        ),
        frame(
            "find",
            &["locate"],
            &[File, Folder, Text],
            &["query"],
            Reversible,
        ),
        frame("play", &["resume", "put on"], &[Media], &[], Reversible),
        frame("pause", &["hold"], &[Media], &[], Reversible),
        frame("type", &["write", "enter"], &[Text], &["text"], Reversible),
        // Make something new: a note, a document, a tab. The note routines
        // take the text as a String slot (Text) and name the app they make
        // it in (App, so a fuzzily heard app name still counts). Reversible:
        // what was made can be deleted.
        frame(
            "new",
            &[
                "create",
                "create a",
                "create an",
                "create a new",
                "make a",
                "make a new",
                "add a new",
                "start a new",
            ],
            &[Text, File, App, Tab],
            &[],
            Reversible,
        ),
        frame(
            "message",
            &["dm", "text", "email", "write to", "write an email to"],
            &[Conversation, Text],
            &["person"],
            Irreversible,
        ),
        frame(
            "send",
            &["send a message to", "send an email to"],
            &[Conversation, Message, Text, File],
            &["person"],
            Irreversible,
        ),
        frame(
            "reply",
            &["respond", "answer"],
            &[Conversation, Message, Text],
            &["text"],
            Irreversible,
        ),
        frame(
            "delete",
            &["remove", "erase", "trash"],
            &[Message, File, Folder, Conversation, Tab],
            &["object"],
            Irreversible,
        ),
        frame("pay", &["transfer"], &[Text], &["object"], Irreversible),
        frame(
            "post",
            &["publish", "tweet"],
            &[Message, Text],
            &["text"],
            Irreversible,
        ),
    ]
}

/// Frames close enough in meaning to share tier 2 candidates. Each group
/// names one intent: bring something forward (open, show, switch to), put
/// it away (close, quit), look something up (search, find), address
/// someone (message, send, reply), write something down (new, type: a
/// new note is written text). Frames of a group overlap in object
/// types (an app or a window for the first group), and none mixes
/// opposite intents or a reversible frame with an irreversible one.
pub const SHARED_FRAMES: &[&[&str]] = &[
    &["open", "show", "switch to"],
    &["close", "quit"],
    &["search", "find"],
    &["message", "send", "reply"],
    &["new", "type"],
];

/// A frame recognized at the start of an utterance.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameHit {
    /// The frame.
    pub frame: VerbFrame,
    /// Number of words the verb or alias took.
    pub words: usize,
}

/// Frames with their verbs and aliases normalized, for lookup.
#[derive(Debug, Clone)]
pub struct Frames {
    frames: Vec<VerbFrame>,
    /// (normalized words of a verb or alias, frame index), longest first.
    phrases: Vec<(Vec<String>, usize)>,
}

impl Default for Frames {
    fn default() -> Self {
        Frames::new(default_frames())
    }
}

impl Frames {
    /// Indexes frames.
    pub fn new(frames: Vec<VerbFrame>) -> Self {
        let mut phrases = Vec::new();
        for (i, f) in frames.iter().enumerate() {
            for p in std::iter::once(&f.verb).chain(&f.aliases) {
                let w = fold_numbers(raw_words(p));
                if !w.is_empty() {
                    phrases.push((w, i));
                }
            }
        }
        phrases.sort_by_key(|p| std::cmp::Reverse(p.0.len()));
        Frames { frames, phrases }
    }

    /// Every frame.
    pub fn all(&self) -> &[VerbFrame] {
        &self.frames
    }

    /// The frame named by `verb` or one of its aliases.
    pub fn by_verb(&self, verb: &str) -> Option<&VerbFrame> {
        let w = fold_numbers(raw_words(verb));
        self.phrases
            .iter()
            .find(|(p, _)| *p == w)
            .map(|(_, i)| &self.frames[*i])
    }

    /// The frame selected by the leading words, longest alias first.
    pub fn leading(&self, words: &[String]) -> Option<FrameHit> {
        self.phrases
            .iter()
            .find(|(p, _)| words.len() >= p.len() && words[..p.len()] == p[..])
            .map(|(p, i)| FrameHit {
                frame: self.frames[*i].clone(),
                words: p.len(),
            })
    }

    /// True when a request in frame `said` may be served by a routine of
    /// frame `routine`: the same frame, or two frames of one
    /// [`SHARED_FRAMES`] group that also share an object type.
    pub fn shares(&self, said: &str, routine: &str) -> bool {
        if said == routine {
            return true;
        }
        let grouped = SHARED_FRAMES
            .iter()
            .any(|g| g.contains(&said) && g.contains(&routine));
        let overlap = match (self.by_verb(said), self.by_verb(routine)) {
            (Some(a), Some(b)) => a.objects.iter().any(|o| b.objects.contains(o)),
            _ => false,
        };
        grouped && overlap
    }

    /// The frame a routine is tied to by its `verb`.
    pub fn of_routine(&self, routine: &Routine) -> Option<&VerbFrame> {
        routine.verb.as_deref().and_then(|v| self.by_verb(v))
    }

    /// True when the routine must be treated as irreversible: it says so,
    /// or its frame is irreversible. A frame never makes a routine
    /// reversible.
    pub fn irreversible(&self, routine: &Routine) -> bool {
        !routine.reversible
            || self
                .of_routine(routine)
                .is_some_and(|f| f.risk == RiskClass::Irreversible)
    }
}

/// True when a slot of this type can hold an object of one of the frame's
/// object types. Channels count as conversations.
pub fn frame_allows(frame: &VerbFrame, ty: SlotType) -> bool {
    frame.objects.iter().any(|o| o.slot_types().contains(&ty))
}

#[cfg(test)]
mod tests {
    #[test]
    fn related_frames_share_candidates() {
        let f = super::Frames::default();
        assert!(f.shares("show", "open"));
        assert!(f.shares("switch to", "show"));
        assert!(f.shares("quit", "close"));
        assert!(!f.shares("close", "open"));
        assert!(!f.shares("open", "delete"));
        assert!(!f.shares("type", "message"));
        assert!(f.shares("new", "type"));
        assert!(!f.shares("new", "delete"));
    }

    #[test]
    fn new_and_create_are_one_reversible_frame() {
        let f = Frames::default();
        for said in ["new", "create", "create a", "create a new", "make a new"] {
            let frame = f.by_verb(said).unwrap();
            assert_eq!(frame.verb, "new", "{said}");
            assert_eq!(frame.risk, RiskClass::Reversible);
            assert!(frame.objects.contains(&ObjectType::Text));
        }
        let hit = f.leading(&normalize("create a note saying hi")).unwrap();
        assert_eq!((hit.frame.verb.as_str(), hit.words), ("new", 2));
        // `start` alone stays open's alias.
        assert_eq!(
            f.leading(&normalize("start slack")).unwrap().frame.verb,
            "open"
        );
    }

    use super::*;
    use crate::normalize::normalize;

    #[test]
    fn ships_the_required_frames() {
        let f = Frames::default();
        for verb in [
            "open",
            "show",
            "switch to",
            "close",
            "quit",
            "search",
            "find",
            "play",
            "pause",
            "type",
            "message",
            "send",
            "reply",
            "delete",
        ] {
            assert!(f.by_verb(verb).is_some(), "{verb}");
        }
        let open = f.by_verb("open").unwrap();
        for o in [
            ObjectType::App,
            ObjectType::Conversation,
            ObjectType::Tab,
            ObjectType::File,
            ObjectType::Folder,
            ObjectType::Url,
            ObjectType::SettingsPane,
        ] {
            assert!(open.objects.contains(&o), "{o:?}");
        }
        for v in ["send", "delete", "pay", "post", "message", "reply"] {
            assert_eq!(f.by_verb(v).unwrap().risk, RiskClass::Irreversible, "{v}");
        }
        assert_eq!(f.by_verb("open").unwrap().risk, RiskClass::Reversible);
    }

    #[test]
    fn leading_verb_takes_the_longest_alias() {
        let f = Frames::default();
        let hit = f.leading(&normalize("switch to safari")).unwrap();
        assert_eq!((hit.frame.verb.as_str(), hit.words), ("switch to", 2));
        let hit = f.leading(&normalize("send a message to jack")).unwrap();
        assert_eq!((hit.frame.verb.as_str(), hit.words), ("send", 4));
        assert_eq!(
            f.leading(&normalize("dm jack")).unwrap().frame.verb,
            "message"
        );
        assert!(f.leading(&normalize("mute the sound")).is_none());
        assert!(f.leading(&[]).is_none());
    }

    #[test]
    fn a_frame_never_lowers_risk() {
        let f = Frames::default();
        let mut r: Routine = serde_json::from_str(
            r#"{"id":"x","triggers":["open x"],"reversible":false,"routes":[{"via":"ui","steps":[]}],"verb":"open"}"#,
        )
        .unwrap();
        assert!(
            f.irreversible(&r),
            "irreversible routine under a reversible verb"
        );
        r.reversible = true;
        assert!(!f.irreversible(&r));
        r.verb = Some("send".into());
        assert!(
            f.irreversible(&r),
            "reversible routine under an irreversible verb"
        );
    }

    #[test]
    fn frame_object_types() {
        let f = Frames::default();
        let open = f.by_verb("open").unwrap();
        assert!(frame_allows(open, SlotType::App));
        assert!(frame_allows(open, SlotType::Contact));
        assert!(frame_allows(open, SlotType::Channel));
        let quit = f.by_verb("quit").unwrap();
        assert!(!frame_allows(quit, SlotType::Contact));
    }
}
