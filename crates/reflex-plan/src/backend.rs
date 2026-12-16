//! Which tier 3 backend an app uses (decision D18), and whether an app may
//! be planned at all.

use reflex_types::{AppId, PlanBackend};

/// Whether planning may send the tree of `app` to the provider: only when
/// its id, or `map_bundle` (the bundle id of its app map), is in
/// `plan_apps`, compared without regard to case or surrounding spaces. No
/// app, or an empty list: never.
pub fn plan_allowed(plan_apps: &[String], app: Option<&AppId>, map_bundle: Option<&str>) -> bool {
    let Some(app) = app else {
        return false;
    };
    plan_apps.iter().map(|a| a.trim()).any(|allowed| {
        !allowed.is_empty()
            && (allowed.eq_ignore_ascii_case(app.as_str())
                || map_bundle.is_some_and(|b| allowed.eq_ignore_ascii_case(b.trim())))
    })
}

/// Picks the backend for one app: the record in the store, else the app
/// map, else the realtime backend when it is configured and the user
/// enabled it, else text.
///
/// Realtime is never reached by default: it sends screen frames off the
/// machine, so without a record or a map it needs
/// `realtime_configured_and_enabled`.
pub fn choose_backend(
    store_record: Option<PlanBackend>,
    map: Option<PlanBackend>,
    realtime_configured_and_enabled: bool,
) -> PlanBackend {
    store_record
        .or(map)
        .unwrap_or(if realtime_configured_and_enabled {
            PlanBackend::Realtime
        } else {
            PlanBackend::Text
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_listed_app_or_its_bundle_may_be_planned() {
        let list = vec![
            " Notes ".to_owned(),
            "com.example.mail".to_owned(),
            String::new(),
        ];
        let notes = AppId::from("notes");
        let mail = AppId::from("mail");
        assert!(plan_allowed(&list, Some(&notes), None));
        assert!(plan_allowed(&list, Some(&mail), Some("COM.example.Mail")));
        assert!(!plan_allowed(&list, Some(&mail), None));
        assert!(!plan_allowed(&list, None, Some("com.example.mail")));
        assert!(!plan_allowed(&[], Some(&notes), None));
        assert!(!plan_allowed(
            &[String::new()],
            Some(&AppId::from("")),
            Some("")
        ));
    }
}
