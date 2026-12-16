use crate::{AppId, Entity};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The kind of thing a slot holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SlotType {
    /// Free text, such as a message body.
    String,
    /// A person in an app.
    Contact,
    /// A channel, room or group conversation.
    Channel,
    /// An installed app.
    App,
    /// A file.
    File,
    /// A folder.
    Folder,
    /// A web address.
    Url,
    /// A number.
    Number,
    /// A named setting or preference pane.
    Setting,
}

/// How a slot gets its value.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Resolve {
    /// The words matched by the trigger are the value.
    #[default]
    Literal,
    /// Look the words up in the entity cache, then fall back to the decision model.
    EntityCache,
    /// Ask the decision model to pick among candidates read off the app.
    Decide,
    /// Always ask the user.
    Ask,
}

/// What to do when the request gives no value for a slot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Missing {
    /// Ask the user for it.
    #[default]
    Ask,
    /// Treat the routine as not matched.
    Fail,
}

/// Declaration of one slot of a routine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotSpec {
    /// What the slot holds.
    #[serde(rename = "type")]
    pub ty: SlotType,
    /// The app whose entities fill the slot, when it holds an entity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<AppId>,
    /// How the value is found.
    #[serde(default)]
    pub resolve: Resolve,
    /// What to do when the request has no value for it.
    #[serde(default)]
    pub missing: Missing,
    /// True when the value is a secret (a password, a code). It is never
    /// shown in the intended-outcome sentence, a confirmation, a record or
    /// a trace, whatever field it is typed into.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub secure: bool,
}

impl SlotSpec {
    /// A slot of type `ty` with every other setting at its default. Prefer
    /// this to a struct literal: it keeps compiling when a field is added.
    pub fn new(ty: SlotType) -> Self {
        SlotSpec {
            ty,
            app: None,
            resolve: Resolve::default(),
            missing: Missing::default(),
            secure: false,
        }
    }
}

/// A resolved slot value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotValue {
    /// Plain text.
    Text(String),
    /// A resolved entity with its app identifiers.
    Entity(Entity),
}

impl SlotValue {
    /// The text a template placeholder without a field renders to: the text
    /// itself, or the entity's name.
    pub fn display(&self) -> &str {
        match self {
            SlotValue::Text(t) => t,
            SlotValue::Entity(e) => &e.name,
        }
    }

    /// The value of `field`: `name` on an entity, or one of its identifiers.
    /// Text has no fields.
    pub fn field(&self, field: &str) -> Option<&str> {
        match self {
            SlotValue::Text(_) => None,
            SlotValue::Entity(e) if field == "name" => Some(&e.name),
            SlotValue::Entity(e) => e.ids.get(field).map(String::as_str),
        }
    }
}

/// Resolved slot values by slot name.
pub type SlotValues = BTreeMap<String, SlotValue>;
