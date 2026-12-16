//! Routines read from an app's menu bar, so "do X" works in any app
//! without a hand-written map.
//!
//! [`MenuScanner`] reads the menu bar of a running app
//! ([`reflex_types::AxSource::menus`]: the menu bar only, no input sent,
//! nothing brought forward), makes one routine per safe item
//! ([`reflex_store::menu_routines_with_skipped`]: unsafe items are not
//! generated at all) and stores them with the app's version
//! ([`crate::session::StoreLoader::add_menu_scan`]). The session scans
//! the app in question when a request matched nothing, and the frontmost
//! app in the background at start and after each request
//! ([`MenuParts::background`]). Reflex's own menus are never read.
//!
//! An app is scanned again when its version changes: by default a hash of
//! the bundle's `Contents/Info.plist`; when that cannot be read, the stored
//! scan stands (its version is then a hash of the item list).

use crate::session::StoreLoader;
use reflex_store::{InstalledApp, MenuSkip};
use reflex_types::{AppId, AxSource, MenuItem, Routine, StepAction};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// The bundle id of Reflex itself: its menus are never read.
pub const REFLEX_BUNDLE_ID: &str = "dev.reflex.app";

/// How long a scan during a request may take before "Reading <App>'s
/// menus…" is shown.
pub const NOTICE_AFTER: Duration = Duration::from_millis(300);

/// How long an app whose menus could not be read is left alone.
pub const RETRY_AFTER: Duration = Duration::from_secs(60);

/// The id prefix of every menu routine.
pub const ID_PREFIX: &str = "menu.";

/// The version of an installed app, or `None` when it cannot be told.
pub type VersionOf = Arc<dyn Fn(&InstalledApp) -> Option<String> + Send + Sync>;

/// How the session uses menu scans.
#[derive(Clone, Default)]
pub struct MenuParts {
    /// Menu routines are used at all (config `menus.enabled`, off by
    /// default). When false, nothing is scanned, and menu routines already
    /// stored are neither matched nor offered.
    pub enabled: bool,
    /// Scan the frontmost app in the background, at start and after each
    /// request, when it has no scan. Off by default (tests, the fixture
    /// target); on for the Mac.
    pub background: bool,
    /// The app's version; `None` reads the bundle's `Info.plist`.
    pub version: Option<VersionOf>,
}

impl std::fmt::Debug for MenuParts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MenuParts")
            .field("enabled", &self.enabled)
            .field("background", &self.background)
            .field("version", &self.version.is_some())
            .finish()
    }
}

/// What one scan did.
#[derive(Debug, Clone, PartialEq)]
pub struct MenuScan {
    /// The app.
    pub app: AppId,
    /// Leaf items read.
    pub items: usize,
    /// Routines stored.
    pub stored: usize,
    /// Of those, routines with a shortcut route.
    pub with_shortcut: usize,
    /// Items left out, and why.
    pub skipped: Vec<(Vec<String>, MenuSkip)>,
    /// Time to read, make and store, in milliseconds.
    pub elapsed_ms: u64,
}

/// The declared risk of a menu routine's command step.
pub use reflex_store::MENU_RISK;

/// True for a menu routine whose only declared risk is [`MENU_RISK`] (or
/// none, for one stored before the marker), active: the one exception to
/// "irreversible is never remembered nor offered". It asks on first use
/// ([`MenuGate`]) and a yes may then be remembered.
pub fn first_use_only(r: &Routine) -> bool {
    is_menu_routine(r)
        && r.status == reflex_types::Status::Active
        && r.routes
            .iter()
            .flat_map(|x| x.steps())
            .all(|s| s.risk.as_deref().is_none_or(|k| k.trim() == MENU_RISK))
}

/// The executor's gate: during a menu routine's run, every step other than
/// bringing the app forward asks ([`crate::confirms::MENU_REASON`] added
/// when the step carries no `menu` risk, for a routine stored before the
/// store marked them); the confirmer remembers a yes. Every other decision
/// is the inner gate's.
pub struct MenuGate {
    /// The gate.
    pub inner: Arc<dyn reflex_types::SafetyGate>,
    /// The routine running.
    pub scope: crate::confirms::Scope,
}

impl MenuGate {
    /// The inner gate's decision, made to ask for any step but a launch of
    /// a menu routine's run. Only ever stricter: a confirm stays a confirm,
    /// reasons and countdown are kept.
    fn tighten(
        &self,
        input: &reflex_types::GateInput,
        mut d: reflex_types::GateDecision,
    ) -> reflex_types::GateDecision {
        let menu = self
            .scope
            .lock()
            .ok()
            .and_then(|s| s.as_ref().map(|s| s.menu.is_some()))
            .unwrap_or(false);
        if menu && !matches!(input.action, StepAction::Launch(_)) {
            if !d.reasons.iter().any(|r| r == crate::confirms::MENU_REASON) {
                d.reasons.push(crate::confirms::MENU_REASON.to_owned());
            }
            d.verdict = reflex_types::Verdict::Confirm;
        }
        d
    }
}

impl reflex_types::SafetyGate for MenuGate {
    fn assess(&self, input: &reflex_types::GateInput) -> reflex_types::GateDecision {
        self.tighten(input, self.inner.assess(input))
    }

    /// The context goes to the inner gate as is; this gate's own rule
    /// applies on top.
    fn assess_in(
        &self,
        input: &reflex_types::GateInput,
        context: &reflex_types::GateContext,
    ) -> reflex_types::GateDecision {
        self.tighten(input, self.inner.assess_in(input, context))
    }
}

/// True for a routine made from a menu item.
pub fn is_menu_routine(r: &Routine) -> bool {
    r.id.as_str().starts_with(ID_PREFIX)
}

/// True when `r` is a menu routine of `app` (a bundle id).
pub fn is_menu_routine_of(r: &Routine, app: &str) -> bool {
    is_menu_routine(r)
        && r.valid_for
            .as_ref()
            .is_some_and(|v| v.app.as_str().eq_ignore_ascii_case(app.trim()))
}

/// The route order of a menu routine: routes with a proven time-to-done
/// first, fastest first (as [`Routine::routes_by_time_to_done`]), then the
/// shortcut route before pressing the item by title: a key press needs no
/// menu to open. `None` for any other routine (the executor's own order).
pub fn shortcut_first(r: &Routine) -> Option<Vec<usize>> {
    if !is_menu_routine(r) {
        return None;
    }
    let proven = |i: usize| {
        r.route_key(i)
            .and_then(|k| r.stats.routes.get(&k))
            .and_then(|s| s.proven_ms())
            .is_some()
    };
    let has_press = |i: usize| {
        r.routes[i]
            .steps()
            .iter()
            .any(|s| matches!(s.action, StepAction::Press(_)))
    };
    let mut order = r.routes_by_time_to_done();
    // Stable: proven routes keep their order and stay first.
    order.sort_by_key(|&i| (!proven(i), proven(i) || !has_press(i)));
    Some(order)
}

/// True when the routine has a keyboard-shortcut route: its item is a
/// static command, not user content (a history entry, a bookmark, a
/// window or a recent file has none). Only these go to the model pick.
pub fn has_shortcut(r: &Routine) -> bool {
    r.routes.iter().any(|route| {
        route
            .steps()
            .iter()
            .any(|s| matches!(s.action, StepAction::Press(_)))
    })
}

/// True for Reflex itself.
pub fn is_reflex(app: &AppId) -> bool {
    app.as_str().trim().eq_ignore_ascii_case(REFLEX_BUNDLE_ID)
}

/// A short readable reason for a skipped item.
pub fn skip_reason(s: &MenuSkip) -> String {
    match s {
        MenuSkip::Unsafe { category, word } => format!("unsafe ({category}: {word})"),
        MenuSkip::ReservedShortcut => "reserved shortcut".into(),
        MenuSkip::SystemMenu => "system menu".into(),
        MenuSkip::PrivateSubmenu => "private submenu".into(),
        MenuSkip::NoTitle => "no title".into(),
        MenuSkip::AmbiguousTitle => "ambiguous title, no shortcut".into(),
        MenuSkip::Duplicate => "duplicate".into(),
    }
}

/// 64-bit FNV-1a, for version hashes (not for security).
fn fnv(parts: impl IntoIterator<Item = impl AsRef<[u8]>>) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for p in parts {
        for b in p.as_ref().iter().chain(std::iter::once(&0xff)) {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

/// The default version: a hash of the bundle's `Contents/Info.plist`,
/// which changes with every update of the app.
pub fn plist_version(app: &InstalledApp) -> Option<String> {
    if app.path.as_os_str().is_empty() {
        return None;
    }
    let bytes = std::fs::read(app.path.join("Contents").join("Info.plist")).ok()?;
    Some(format!("plist:{:016x}", fnv([bytes])))
}

/// A hash of an item list, the version of an app whose bundle cannot be
/// read.
pub fn items_version(items: &[MenuItem]) -> String {
    let lines = items.iter().map(|i| {
        format!(
            "{}\u{1f}{}\u{1f}{}",
            i.path.join("\u{1e}"),
            i.shortcut.as_deref().unwrap_or(""),
            i.enabled
        )
    });
    format!("items:{:016x}", fnv(lines))
}

/// Reads, makes and stores menu routines; one scan of an app at a time.
pub struct MenuScanner {
    loader: Arc<dyn StoreLoader>,
    source: Arc<dyn AxSource>,
    version: Option<VersionOf>,
    busy: Mutex<HashSet<String>>,
    done: Condvar,
    failed: Mutex<HashMap<String, Instant>>,
}

impl std::fmt::Debug for MenuScanner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MenuScanner").finish_non_exhaustive()
    }
}

/// Releases an app claimed by [`MenuScanner::claim`].
struct Claim<'a> {
    scanner: &'a MenuScanner,
    key: String,
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        let mut busy = self.scanner.busy.lock().unwrap_or_else(|e| e.into_inner());
        busy.remove(&self.key);
        self.scanner.done.notify_all();
    }
}

fn key_of(app: &AppId) -> String {
    app.as_str().trim().to_lowercase()
}

impl MenuScanner {
    /// A scanner over a loader's store and an accessibility source.
    pub fn new(
        loader: Arc<dyn StoreLoader>,
        source: Arc<dyn AxSource>,
        version: Option<VersionOf>,
    ) -> Self {
        MenuScanner {
            loader,
            source,
            version,
            busy: Mutex::new(HashSet::new()),
            done: Condvar::new(),
            failed: Mutex::new(HashMap::new()),
        }
    }

    /// The installed app for a bundle id, from the loader's catalogue;
    /// an app not in it gets its id as bundle id and no path.
    pub fn installed(&self, app: &AppId) -> InstalledApp {
        let key = app.as_str().trim();
        self.loader
            .installed_apps()
            .into_iter()
            .find(|a| a.bundle_id.eq_ignore_ascii_case(key))
            .unwrap_or_else(|| InstalledApp {
                name: reflex_match::plan::AppNames::fallback(key),
                bundle_id: key.to_owned(),
                path: Default::default(),
            })
    }

    fn version_of(&self, app: &InstalledApp) -> Option<String> {
        match &self.version {
            Some(v) => v(app),
            None => plist_version(app),
        }
    }

    /// The bundle id and version `app` reports now, in the same form as
    /// its menu scans (`plist:<hash>` by default). `None` for Reflex
    /// itself or an app whose version cannot be told.
    pub fn current_version(&self, app: &AppId) -> Option<(String, String)> {
        if is_reflex(app) || app.as_str().trim().is_empty() {
            return None;
        }
        let installed = self.installed(app);
        let version = self.version_of(&installed)?;
        Some((installed.bundle_id, version))
    }

    /// Notes `version` for `bundle_id` with the store. `Ok(None)` when the
    /// loader keeps no versions; `Err` when the store refused, so the
    /// caller can hold the app's routines back rather than trust them.
    pub fn note_version(
        &self,
        bundle_id: &str,
        version: &str,
    ) -> Result<Option<reflex_store::VersionChange>, String> {
        self.loader.note_app_version(bundle_id, version)
    }

    fn failed_lately(&self, app: &AppId) -> bool {
        self.failed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key_of(app))
            .is_some_and(|at| at.elapsed() < RETRY_AFTER)
    }

    /// True when the app has no scan, or one for another version. Never
    /// for Reflex, nor for an app whose menus could not be read in the
    /// last [`RETRY_AFTER`].
    pub fn needs_scan(&self, app: &AppId) -> bool {
        if is_reflex(app) || app.as_str().trim().is_empty() || self.failed_lately(app) {
            return false;
        }
        match self.loader.menu_scan_state(app.as_str()) {
            Ok(None) => true,
            Ok(Some((stored, _))) => self
                .version_of(&self.installed(app))
                .is_some_and(|now| now != stored),
            Err(_) => false,
        }
    }

    /// Waits until no other scan of the app runs, then holds it.
    fn claim(&self, app: &AppId) -> Claim<'_> {
        let key = key_of(app);
        let mut busy = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        while busy.contains(&key) {
            busy = self.done.wait(busy).unwrap_or_else(|e| e.into_inner());
        }
        busy.insert(key.clone());
        Claim { scanner: self, key }
    }

    /// Scans the app when [`MenuScanner::needs_scan`] says so, checked
    /// again once no other scan of it runs. `None`: nothing to do (another
    /// scan may just have stored its routines).
    pub fn scan_if_needed(&self, app: &AppId) -> Option<Result<MenuScan, String>> {
        if !self.needs_scan(app) {
            return None;
        }
        let _claim = self.claim(app);
        if !self.needs_scan(app) {
            return None;
        }
        Some(self.scan_claimed(app))
    }

    /// Scans the app now, whatever its scan state (`reflex menus <app>`).
    pub fn scan(&self, app: &AppId) -> Result<MenuScan, String> {
        if is_reflex(app) {
            return Err("Reflex's own menus are never read".into());
        }
        let _claim = self.claim(app);
        self.scan_claimed(app)
    }

    fn scan_claimed(&self, app: &AppId) -> Result<MenuScan, String> {
        let started = Instant::now();
        let items = match self.source.menus(app) {
            Ok(items) => items,
            Err(e) => {
                self.failed
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(key_of(app), Instant::now());
                return Err(e.to_string());
            }
        };
        let installed = self.installed(app);
        let made = reflex_store::menu_routines_with_skipped(&installed, &items);
        let version = self
            .version_of(&installed)
            .unwrap_or_else(|| items_version(&items));
        let stored = self
            .loader
            .add_menu_scan(&installed.bundle_id, &version, &made)?;
        // The scan's version is the app's version now.
        let _ = self.loader.note_app_version(&installed.bundle_id, &version);
        let with_shortcut = made
            .routines
            .iter()
            .filter(|r| {
                r.routes.iter().any(|route| {
                    route
                        .steps()
                        .iter()
                        .any(|s| matches!(s.action, StepAction::Press(_)))
                })
            })
            .count();
        Ok(MenuScan {
            app: app.clone(),
            items: items.len(),
            stored,
            with_shortcut: with_shortcut.min(stored),
            skipped: made.skipped,
            elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        })
    }

    /// Forgets the app's menu routines and scan. True when there were any.
    pub fn forget(&self, app: &AppId) -> Result<bool, String> {
        let _claim = self.claim(app);
        self.failed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key_of(app));
        self.loader.forget_menu_routines(app.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(path: &[&str], shortcut: Option<&str>) -> MenuItem {
        MenuItem {
            path: path.iter().map(|s| s.to_string()).collect(),
            shortcut: shortcut.map(str::to_owned),
            enabled: true,
        }
    }

    #[test]
    fn the_item_version_changes_with_the_items() {
        let a = vec![item(&["View", "Zoom In"], Some("cmd+="))];
        let mut b = a.clone();
        assert_eq!(items_version(&a), items_version(&b));
        b[0].shortcut = Some("cmd+shift+=".into());
        assert_ne!(items_version(&a), items_version(&b));
    }

    #[test]
    fn reflex_is_never_scanned() {
        assert!(is_reflex(&AppId::from("dev.reflex.app")));
        assert!(is_reflex(&AppId::from("DEV.Reflex.App ")));
        assert!(!is_reflex(&AppId::from("dev.reflex.fixture")));
    }

    #[test]
    fn a_bundle_without_a_plist_has_no_version() {
        let app = InstalledApp {
            name: "X".into(),
            bundle_id: "com.example.x".into(),
            path: Default::default(),
        };
        assert_eq!(plist_version(&app), None);
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("Contents")).unwrap();
        std::fs::write(dir.path().join("Contents/Info.plist"), "v1").unwrap();
        let app = InstalledApp {
            path: dir.path().to_path_buf(),
            ..app
        };
        let v1 = plist_version(&app).unwrap();
        std::fs::write(dir.path().join("Contents/Info.plist"), "v2").unwrap();
        assert_ne!(plist_version(&app).unwrap(), v1);
    }

    fn fixture_routine() -> Routine {
        let app = InstalledApp {
            name: "Example".into(),
            bundle_id: "com.example.x".into(),
            path: Default::default(),
        };
        reflex_store::menu_routines(&app, &[item(&["View", "Zoom In"], Some("cmd+="))]).remove(0)
    }

    fn unmarked(mut r: Routine) -> Routine {
        for route in &mut r.routes {
            if let reflex_types::Route::Ui { steps } = route {
                for s in steps {
                    s.risk = None;
                }
            }
        }
        r
    }

    #[test]
    fn a_store_menu_routine_is_first_use_only_marked_or_not_and_no_other_risk_is() {
        let r = fixture_routine();
        assert!(!r.reversible, "the store makes them irreversible");
        assert!(r
            .routes
            .iter()
            .flat_map(|x| x.steps())
            .any(|s| s.risk.as_deref() == Some(MENU_RISK)));
        assert!(first_use_only(&r));
        assert!(
            first_use_only(&unmarked(r.clone())),
            "stored before the marker"
        );
        let mut other = r.clone();
        if let reflex_types::Route::Ui { steps } = &mut other.routes[0] {
            steps[1].risk = Some("delete".into());
        }
        assert!(!first_use_only(&other), "any other risk");
        let mut hand = r;
        hand.id = reflex_types::RoutineId::from("notes.zoom_in");
        assert!(!first_use_only(&hand), "only menu.* routines");
    }

    struct Allow;
    impl reflex_types::SafetyGate for Allow {
        fn assess(&self, _i: &reflex_types::GateInput) -> reflex_types::GateDecision {
            reflex_types::GateDecision::allow()
        }
    }

    /// Allows only with a native, fully read target; keeps the contexts.
    #[derive(Default)]
    struct Native(Mutex<Vec<reflex_types::GateContext>>);
    impl reflex_types::SafetyGate for Native {
        fn assess(&self, _i: &reflex_types::GateInput) -> reflex_types::GateDecision {
            reflex_types::GateDecision {
                verdict: reflex_types::Verdict::Confirm,
                reasons: vec!["unknown target".into()],
                countdown_ms: 5000,
            }
        }
        fn assess_in(
            &self,
            i: &reflex_types::GateInput,
            c: &reflex_types::GateContext,
        ) -> reflex_types::GateDecision {
            self.0.lock().unwrap().push(c.clone());
            if c.in_web_area == Some(false) {
                reflex_types::GateDecision::allow()
            } else {
                self.assess(i)
            }
        }
    }

    #[test]
    fn the_context_reaches_the_inner_gate_and_never_relaxes_it() {
        use reflex_types::{GateContext, SafetyGate, Verdict};
        let scope: crate::confirms::Scope = Default::default();
        let inner = Arc::new(Native::default());
        let gate = MenuGate {
            inner: inner.clone(),
            scope: scope.clone(),
        };
        let native = GateContext {
            bundle_id: Some("dev.reflex.fixture".into()),
            in_web_area: Some(false),
        };
        let press = input(StepAction::Press("cmd+k".into()));
        // Outside a menu run: the inner gate's own answer, with its context.
        assert_eq!(gate.assess_in(&press, &native).verdict, Verdict::Allow);
        assert_eq!(inner.0.lock().unwrap().last(), Some(&native));
        let unknown = GateContext::default();
        let d = gate.assess_in(&press, &unknown);
        assert_eq!(d.verdict, Verdict::Confirm, "never more lenient");
        assert_eq!(d.countdown_ms, 5000);
        // In a menu run: asks even where the inner gate allows.
        *scope.lock().unwrap() = Some(crate::confirms::RunScope {
            routine: reflex_types::RoutineId::from("menu.x.y"),
            eligible: false,
            apps: Vec::new(),
            menu: Some(crate::confirms::MenuPrompt {
                app: "Fixture".into(),
                item: "Zoom In".into(),
            }),
        });
        assert_eq!(gate.assess_in(&press, &native).verdict, Verdict::Confirm);
    }

    fn input(action: StepAction) -> reflex_types::GateInput {
        reflex_types::GateInput {
            action,
            target_label: None,
            target_role: None,
            context: Some(String::new()),
            target_secure: Some(false),
            declared_risk: None,
            advisory_score: None,
        }
    }

    #[test]
    fn the_gate_asks_for_an_unmarked_menu_step_only_in_a_menu_run() {
        let scope: crate::confirms::Scope = Default::default();
        let gate = MenuGate {
            inner: Arc::new(Allow),
            scope: scope.clone(),
        };
        use reflex_types::SafetyGate;
        let press = input(StepAction::Press("cmd+=".into()));
        assert_eq!(gate.assess(&press).verdict, reflex_types::Verdict::Allow);
        *scope.lock().unwrap() = Some(crate::confirms::RunScope {
            routine: "menu.com.example.x.view.zoom_in".into(),
            eligible: true,
            apps: Vec::new(),
            menu: Some(crate::confirms::MenuPrompt {
                app: "Example".into(),
                item: "Zoom In".into(),
            }),
        });
        let d = gate.assess(&press);
        assert_eq!(d.verdict, reflex_types::Verdict::Confirm);
        assert_eq!(d.reasons, vec![crate::confirms::MENU_REASON.to_string()]);
        let launch = input(StepAction::Launch("com.example.x".into()));
        assert_eq!(gate.assess(&launch).verdict, reflex_types::Verdict::Allow);
        let s = scope.lock().unwrap().clone().unwrap();
        let r = |x: &[&str]| x.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(crate::confirms::rememberable_in(&s, &r(&["declared:menu"])));
        assert!(crate::confirms::rememberable_in(
            &s,
            &r(&["declared:menu", "submit:unknown-effect"])
        ));
        for never in [
            "declared:send",
            "declared:delete",
            "chord:cmd+q",
            "secure-unknown",
        ] {
            assert!(
                !crate::confirms::rememberable_in(&s, &r(&["declared:menu", never])),
                "{never}"
            );
        }
        let plain = crate::confirms::RunScope { menu: None, ..s };
        assert!(!crate::confirms::rememberable_in(
            &plain,
            &r(&["declared:menu"])
        ));
    }
}
