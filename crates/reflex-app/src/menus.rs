//! Routines read from an app's menu bar, so "do X" works in any app
//! without a hand-written map.
//!
//! [`MenuScanner`] reads the menu bar of a running app
//! ([`reflex_types::AxSource::menus`]: the menu bar only, no input sent,
//! nothing brought forward), makes one routine per safe item
//! ([`reflex_store::menu_routines_with_skipped`]: unsafe items are not
//! generated at all) and stores them with the app's version
//! ([`crate::session::StoreLoader::add_menu_routines`]). The session scans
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
        let stored =
            self.loader
                .add_menu_routines(&installed.bundle_id, &version, &made.routines)?;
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
}
