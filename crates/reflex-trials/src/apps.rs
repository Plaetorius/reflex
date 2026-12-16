//! The apps in scope (D29 as narrowed on 2026-12-15: Notes, Obsidian and,
//! added later that day, Calendar; plus the fixture for comparison) and the probes asked of each.
//!
//! A browser trial (Brave) is deferred at the human's request; no browser
//! is listed here.

use crate::observe::Probe;

/// One app the trials may observe or act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppSpec {
    /// Short key used on the command line and in results.
    pub key: &'static str,
    /// Bundle identifier. The trials address the app only by this.
    pub bundle_id: &'static str,
    /// True for an app that holds the human's data.
    pub real: bool,
    /// Structural questions for phase 1.
    pub probes: &'static [Probe],
}

const fn p(name: &'static str, predicate: &'static str) -> Probe {
    Probe { name, predicate }
}

/// Apple Notes.
pub const NOTES: AppSpec = AppSpec {
    key: "notes",
    bundle_id: "com.apple.Notes",
    real: true,
    probes: &[
        p("window", "exists(role=Window)"),
        p("frontmost", "frontmost(com.apple.Notes)"),
        p("window_count_ge_1", "count(role=Window) >= 1"),
        p("text_area", "exists(role=TextArea)"),
        p("one_text_area", "count(role=TextArea) == 1"),
        p("web_area", "exists(role=WebArea)"),
        p("focused_text_area", "focused(role=TextArea)"),
        p("focused_text_field", "focused(role=TextField)"),
        p(
            "menu_new_note",
            r#"exists(role=MenuItem, title="New Note")"#,
        ),
        p("menu_file", r#"exists(role=MenuBarItem, title="File")"#),
        p("rows", "count(role=Row) > 0"),
        p("search_field", "exists(role=TextField)"),
        p("toolbar", "exists(role=Toolbar)"),
    ],
};

/// Obsidian (Electron).
pub const OBSIDIAN: AppSpec = AppSpec {
    key: "obsidian",
    bundle_id: "md.obsidian",
    real: true,
    probes: &[
        p("window", "exists(role=Window)"),
        p("frontmost", "frontmost(md.obsidian)"),
        p("window_count_ge_1", "count(role=Window) >= 1"),
        p("web_area", "exists(role=WebArea)"),
        p("text_area", "exists(role=TextArea)"),
        p("one_text_area", "count(role=TextArea) == 1"),
        p("text_field", "exists(role=TextField)"),
        p("focused_text_area", "focused(role=TextArea)"),
        p("focused_text_field", "focused(role=TextField)"),
        p(
            "menu_new_note",
            r#"exists(role=MenuItem, title="New note")"#,
        ),
        p("menu_file", r#"exists(role=MenuBarItem, title="File")"#),
        p("buttons", "count(role=Button) > 0"),
        p("groups_gt_50", "count(role=Group) > 50"),
    ],
};

/// Apple Calendar. Added by the human on 2026-12-15: view changes only,
/// never an event write, never an attendee.
pub const CALENDAR: AppSpec = AppSpec {
    key: "calendar",
    bundle_id: "com.apple.iCal",
    real: true,
    probes: &[
        p("window", "exists(role=Window)"),
        p("frontmost", "frontmost(com.apple.iCal)"),
        p("radio_group", "exists(role=RadioGroup)"),
        p("radio_day", r#"exists(role=RadioButton, title="Day")"#),
        p("radio_week", r#"exists(role=RadioButton, title="Week")"#),
        p("radio_month", r#"exists(role=RadioButton, title="Month")"#),
        p("radio_year", r#"exists(role=RadioButton, title="Year")"#),
        p(
            "week_selected",
            r#"value(role=RadioButton, title="Week") == "1""#,
        ),
        p(
            "month_selected",
            r#"value(role=RadioButton, title="Month") == "1""#,
        ),
        p("menu_day", r#"exists(role=MenuItem, title="Day")"#),
        p("menu_week", r#"exists(role=MenuItem, title="Week")"#),
        p("menu_month", r#"exists(role=MenuItem, title="Month")"#),
        p("menu_year", r#"exists(role=MenuItem, title="Year")"#),
        p(
            "menu_go_to_today",
            r#"exists(role=MenuItem, title="Go to Today")"#,
        ),
        p("button_today", r#"exists(role=Button, title="Today")"#),
        p("search_field", "exists(role=TextField)"),
        p("web_area", "exists(role=WebArea)"),
    ],
};

/// The native fixture app, for comparison.
pub const FIXTURE: AppSpec = AppSpec {
    key: "fixture",
    bundle_id: "dev.reflex.fixture",
    real: false,
    probes: &[
        p("window", "exists(role=Window)"),
        p("frontmost", "frontmost(dev.reflex.fixture)"),
        p("window_count_ge_1", "count(role=Window) >= 1"),
        p("search", "exists(id=search)"),
        p("focused_search", "focused(id=search)"),
        p("results_list", "exists(role=List, id=results)"),
        p("web_area", "exists(role=WebArea)"),
    ],
};

/// Every app the trials know, in table order.
pub const ALL: [AppSpec; 4] = [FIXTURE, NOTES, OBSIDIAN, CALENDAR];

/// The app with this key.
pub fn spec(key: &str) -> Option<AppSpec> {
    ALL.iter()
        .copied()
        .find(|a| a.key.eq_ignore_ascii_case(key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use reflex_types::Predicate;

    #[test]
    fn every_probe_parses() {
        for app in ALL {
            for probe in app.probes {
                assert!(
                    probe.predicate.parse::<Predicate>().is_ok(),
                    "{}: {}",
                    app.key,
                    probe.predicate
                );
            }
        }
    }

    #[test]
    fn no_browser_is_in_scope() {
        for app in ALL {
            let b = app.bundle_id.to_lowercase();
            assert!(!b.contains("brave") && !b.contains("chrome") && !b.contains("safari"));
        }
        assert!(spec("brave").is_none());
    }
}
