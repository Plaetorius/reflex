//! Verb frames (amendment 2): what may follow a leading verb.

use crate::SlotType;
use serde::{Deserialize, Serialize};

/// A kind of thing a verb can take as its object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectType {
    /// An installed app.
    App,
    /// A conversation with a person or a channel.
    Conversation,
    /// An open browser tab.
    Tab,
    /// A file.
    File,
    /// A folder.
    Folder,
    /// A web address.
    Url,
    /// A pane of the system settings.
    SettingsPane,
    /// A window of a running app.
    Window,
    /// Something playable: a song, a video, the current media.
    Media,
    /// A message, as the thing replied to, sent or deleted.
    Message,
    /// Free text: what to type, search for or say.
    Text,
}

impl ObjectType {
    /// Every slot type that can hold an object of this kind. A
    /// conversation is with a contact or in a channel.
    pub fn slot_types(self) -> Vec<SlotType> {
        match self {
            ObjectType::Conversation => vec![SlotType::Contact, SlotType::Channel],
            other => vec![other.slot_type()],
        }
    }

    /// The main slot type that holds an object of this kind. See
    /// [`ObjectType::slot_types`] for all of them.
    pub fn slot_type(self) -> SlotType {
        match self {
            ObjectType::App => SlotType::App,
            ObjectType::Conversation => SlotType::Contact,
            ObjectType::File => SlotType::File,
            ObjectType::Folder => SlotType::Folder,
            ObjectType::Url => SlotType::Url,
            ObjectType::SettingsPane => SlotType::Setting,
            ObjectType::Tab
            | ObjectType::Window
            | ObjectType::Media
            | ObjectType::Message
            | ObjectType::Text => SlotType::String,
        }
    }
}

/// Whether a frame's effect can be undone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskClass {
    /// Can be undone. Its preparation may start on a partial transcript.
    Reversible,
    /// Cannot be undone (send, delete, pay, post). Prepares nothing with
    /// an external effect and waits for the end of the utterance and the
    /// safety gate.
    Irreversible,
}

/// What a leading verb allows: its objects, the slots it needs, its risk.
///
/// After the verb, speech matching and the tier 2 choice are restricted to
/// the frame's object types. A frame never lowers risk: a routine or a
/// step may still be riskier than its frame says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerbFrame {
    /// The verb, lowercase, for example `open` or `switch to`.
    pub verb: String,
    /// Other ways to say it.
    #[serde(default)]
    pub aliases: Vec<String>,
    /// The kinds of object the verb can take.
    pub objects: Vec<ObjectType>,
    /// Slots that must be filled. When the utterance ends with one empty,
    /// only that slot is asked for.
    #[serde(default)]
    pub required_slots: Vec<String>,
    /// The frame's risk class.
    pub risk: RiskClass,
}
