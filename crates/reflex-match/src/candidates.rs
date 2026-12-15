//! Where object candidates come from: installed apps, open tabs, recent
//! files. Conversations come from the entity cache in the store.

use reflex_types::ObjectType;

/// One thing the user may name after a verb.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateItem {
    /// The name as the user says it, for example `Slack`.
    pub name: String,
    /// What kind of object it is.
    pub object: ObjectType,
    /// For an app, its bundle identifier, needed to launch it hidden.
    pub bundle_id: Option<String>,
}

impl CandidateItem {
    /// An installed app.
    pub fn app(name: &str, bundle_id: &str) -> Self {
        CandidateItem {
            name: name.to_owned(),
            object: ObjectType::App,
            bundle_id: Some(bundle_id.to_owned()),
        }
    }

    /// Any other object.
    pub fn new(name: &str, object: ObjectType) -> Self {
        CandidateItem {
            name: name.to_owned(),
            object,
            bundle_id: None,
        }
    }
}

/// Supplies the candidates of one object type. Implemented by the app on
/// top of the platform (installed apps, open browser tabs, recent files);
/// faked in tests. Must be cheap: it is read when the matcher is built.
pub trait CandidateSource: Send + Sync {
    /// The candidates of this type.
    fn candidates(&self, object: ObjectType) -> Vec<CandidateItem>;
}

/// A fixed list of candidates.
#[derive(Debug, Clone, Default)]
pub struct StaticCandidates(pub Vec<CandidateItem>);

impl CandidateSource for StaticCandidates {
    fn candidates(&self, object: ObjectType) -> Vec<CandidateItem> {
        self.0
            .iter()
            .filter(|c| c.object == object)
            .cloned()
            .collect()
    }
}
