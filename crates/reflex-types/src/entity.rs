use crate::{AppId, PlanBackend, Routine, Selector, SlotType};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Who resolved a name to its app identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResolvedBy {
    /// Matched by tier 1 against a name the user said, with no model.
    Tier1,
    /// The local decision model picked it from candidates.
    Decide,
    /// The user was asked.
    User,
    /// An app API returned it.
    Api,
}

/// One entry of the entity cache: a name the user says, mapped to app IDs.
///
/// Two entries may share a name and an app. That is stored ambiguity, and it
/// is resolved by recency or by asking.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entity {
    /// The name as the user says it.
    pub name: String,
    /// The app the identifiers belong to.
    pub app: AppId,
    /// What kind of thing it is.
    pub kind: SlotType,
    /// App identifiers, for example `team_id` and `user_id`.
    #[serde(default)]
    pub ids: BTreeMap<String, String>,
    /// How the entry was resolved.
    pub resolved_by: ResolvedBy,
    /// ISO 8601 date or timestamp of the last use, in UTC. Text order is time
    /// order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used: Option<String>,
}

/// A deep link an app accepts, with placeholders for identifiers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkTemplate {
    /// What the link opens, for example `dm`.
    pub name: String,
    /// The URL template, for example `slack://user?team={team_id}&id={user_id}`.
    pub url: String,
}

/// A named, stable element of an app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Landmark {
    /// Name used by routines, for example `search`.
    pub name: String,
    /// How to find the element.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<Selector>,
    /// Key chord that reaches it, for example `cmd+k`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut: Option<String>,
}

/// A named state of an app and the predicate that detects it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateDef {
    /// State name, for example `signed_out`.
    pub name: String,
    /// Predicate text that is true in this state.
    pub detect: String,
}

/// What Reflex knows about one app without having learned it.
///
/// A map is untrusted input. Its risk labels can raise risk and never lower
/// it, and every step of its routines is still checked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppMap {
    /// Short app name.
    pub app: AppId,
    /// Platform bundle identifier, for example `com.tinyspeck.slackmacgap`.
    pub bundle_id: String,
    /// Display names the user may say, for example `Slack`.
    #[serde(default)]
    pub names: Vec<String>,
    /// App versions the map was written for, for example `4.x`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub versions: Option<String>,
    /// URL schemes the app registers, without `://`.
    #[serde(default)]
    pub url_schemes: Vec<String>,
    /// Which tier 3 backend the app needs. `None` when the map does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_backend: Option<PlanBackend>,
    /// Kinds of entity the app has.
    #[serde(default)]
    pub entities: Vec<SlotType>,
    /// Deep links.
    #[serde(default)]
    pub links: Vec<LinkTemplate>,
    /// Stable elements.
    #[serde(default)]
    pub landmarks: Vec<Landmark>,
    /// Detectable states.
    #[serde(default)]
    pub states: Vec<StateDef>,
    /// Routines published with the map.
    #[serde(default)]
    pub routines: Vec<Routine>,
}
