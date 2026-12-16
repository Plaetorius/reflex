//! On-demand app lookup: an app the start-up catalogue does not know, found
//! by name in the system's own index of application bundles and a fresh
//! scan of the standard app folders. Deterministic and local: no model, no
//! fuzzy guessing, no UI.
//!
//! Only an app in a trusted folder (the folders the start-up scan reads,
//! judged by the bundle's real location after symlinks) is returned for
//! opening. A match anywhere else is returned as [`AppLookup::Elsewhere`],
//! for the caller to name and not open; downloads, temporary and cache
//! folders, mounted volumes, the Trash and bundles inside other bundles are
//! never returned at all.
//!
//! The query never reaches another process. [`SpotlightIndex`] runs
//! `/usr/bin/mdfind` with fixed arguments that list every application
//! bundle ([`SpotlightIndex::ARGS`]); the matching happens here. Nothing is
//! logged, and the paths found are for the caller to launch from, not to
//! record.

use crate::startup::{fold_name, name_variants, InstalledApp};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// At most this many apps in [`AppLookup::Many`].
pub const MAX_LOOKUP_RESULTS: usize = 5;

/// What [`find_app`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppLookup {
    /// Exactly one app answers to the name.
    One(InstalledApp),
    /// Several do, best first, at most [`MAX_LOOKUP_RESULTS`].
    Many(Vec<InstalledApp>),
    /// No app in a trusted folder answers to the name, but these do,
    /// elsewhere on disk (best first, at most [`MAX_LOOKUP_RESULTS`]). Not
    /// to be opened automatically: a bundle names itself, and one outside
    /// the app folders may be a look-alike.
    Elsewhere(Vec<InstalledApp>),
    /// None does.
    None,
}

/// Where apps may be found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPlaces {
    /// Folders whose apps may be opened: an app directly in one, or in a
    /// plain subfolder of one (such as `Utilities`), judged after
    /// symlinks are resolved.
    pub trusted: Vec<PathBuf>,
    /// Folders whose apps are never returned, not even as
    /// [`AppLookup::Elsewhere`]. A `.Trash` or `.Trashes` folder anywhere
    /// is never searched either.
    pub never: Vec<PathBuf>,
}

impl AppPlaces {
    /// The start-up scan's folders ([`default_app_dirs`](crate::default_app_dirs))
    /// as trusted; never: `/tmp`, `/private/tmp`, `/var`, `/private/var`,
    /// `/Volumes`, `/System/Library`, and the user's `Downloads`,
    /// `Library/Caches` and `.Trash` (when `HOME` is set).
    pub fn standard() -> Self {
        let mut never: Vec<PathBuf> = [
            "/tmp",
            "/private/tmp",
            "/var",
            "/private/var",
            "/Volumes",
            "/System/Library",
        ]
        .iter()
        .map(PathBuf::from)
        .collect();
        if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
            let home = PathBuf::from(home);
            for sub in ["Downloads", "Library/Caches", ".Trash"] {
                never.push(home.join(sub));
            }
        }
        AppPlaces {
            trusted: crate::default_app_dirs(),
            never,
        }
    }

    /// The trusted folders, resolved (a folder that does not exist is left
    /// out).
    pub(crate) fn trusted_roots(&self) -> Vec<PathBuf> {
        self.trusted
            .iter()
            .filter_map(|d| fs::canonicalize(d).ok())
            .collect()
    }

    /// True when `real` (a resolved bundle path) is in a never-folder.
    pub(crate) fn is_never(&self, real: &Path) -> bool {
        real.components()
            .any(|c| matches!(c.as_os_str().to_str(), Some(".Trash" | ".Trashes")))
            || self.never.iter().any(|n| {
                real.starts_with(n) || fs::canonicalize(n).is_ok_and(|n| real.starts_with(n))
            })
    }
}

/// True when `real`, a resolved bundle path, is directly in one of `roots`
/// or in a plain (non-bundle) subfolder of one.
pub(crate) fn in_trusted(real: &Path, roots: &[PathBuf]) -> bool {
    let Some(parent) = real.parent() else {
        return false;
    };
    roots.iter().any(|r| r == parent)
        || (!is_bundle(parent)
            && parent
                .parent()
                .is_some_and(|g| roots.iter().any(|r| r == g)))
}

fn is_bundle(p: &Path) -> bool {
    p.extension()
        .is_some_and(|e| BUNDLE_EXTENSIONS.iter().any(|b| e.eq_ignore_ascii_case(b)))
}

/// One application bundle an index knows about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedApp {
    /// Path of the `.app` bundle.
    pub path: PathBuf,
    /// When it was last used, in seconds since the Unix epoch, when the
    /// index knows.
    pub last_used: Option<i64>,
}

/// A source of application bundles. It is never given the query: it lists
/// every application bundle it knows, and the lookup matches names itself.
pub trait AppIndex {
    /// Every application bundle the index knows. An index that fails gives
    /// an empty list.
    fn application_bundles(&self) -> Vec<IndexedApp>;
}

/// The Spotlight metadata index, through `/usr/bin/mdfind`.
#[derive(Debug, Clone, Copy, Default)]
pub struct SpotlightIndex;

impl SpotlightIndex {
    /// The program run.
    pub const PROGRAM: &'static str = "/usr/bin/mdfind";
    /// Its arguments, always these: every application bundle, with its
    /// last-used date. No part of a query is ever added.
    pub const ARGS: [&'static str; 3] = [
        "-attr",
        "kMDItemLastUsedDate",
        "kMDItemContentType == \"com.apple.application-bundle\"",
    ];
    /// How long `mdfind` may take before it is stopped and the lookup goes
    /// on with the folder scan alone.
    pub const TIMEOUT: Duration = Duration::from_secs(3);
}

impl AppIndex for SpotlightIndex {
    fn application_bundles(&self) -> Vec<IndexedApp> {
        let Ok(mut child) = Command::new(Self::PROGRAM)
            .args(Self::ARGS)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            return Vec::new();
        };
        let Some(mut stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Vec::new();
        };
        let reader = std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stdout.read_to_string(&mut text);
            text
        });
        let deadline = Instant::now() + Self::TIMEOUT;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
            }
        }
        reader
            .join()
            .map(|text| parse_mdfind_output(&text))
            .unwrap_or_default()
    }
}

/// The lines of `mdfind -attr kMDItemLastUsedDate ...`: a path, then
/// `   kMDItemLastUsedDate = <date or (null)>`.
pub(crate) fn parse_mdfind_output(text: &str) -> Vec<IndexedApp> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|line| match line.rsplit_once("   kMDItemLastUsedDate = ") {
            Some((path, date)) => IndexedApp {
                path: PathBuf::from(path),
                last_used: parse_date(date.trim()),
            },
            None => IndexedApp {
                path: PathBuf::from(line),
                last_used: None,
            },
        })
        .collect()
}

/// `2026-12-16 02:40:53 +0000` as seconds since the Unix epoch.
fn parse_date(s: &str) -> Option<i64> {
    let mut parts = s.split_whitespace();
    let date = parts.next()?;
    let time = parts.next()?;
    let zone = parts.next()?;
    let num = |t: &str| t.parse::<i64>().ok();
    let d: Vec<i64> = date.split('-').map(num).collect::<Option<_>>()?;
    let t: Vec<i64> = time.split(':').map(num).collect::<Option<_>>()?;
    let ([y, m, day], [hh, mm, ss]) = (d.as_slice(), t.as_slice()) else {
        return None;
    };
    let (sign, digits) = zone.split_at(1);
    let z = num(digits)?;
    let offset = (z / 100 * 3600 + z % 100 * 60) * if sign == "-" { -1 } else { 1 };
    // Days from the civil date (proleptic Gregorian).
    let y = if *m <= 2 { y - 1 } else { *y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hh * 3600 + mm * 60 + ss - offset)
}

/// Finds an installed app by name: the Spotlight index plus a fresh scan
/// of [`default_app_dirs`](crate::default_app_dirs). See [`find_app_in`].
pub fn find_app(query: &str) -> AppLookup {
    find_app_in(query, &SpotlightIndex, &AppPlaces::standard())
}

/// Finds an installed app by name in `index` and in a fresh scan of the
/// trusted folders of `places` (each folder and its direct subfolders, as
/// the start-up scan), so an app installed after start is found.
///
/// Every path is resolved (symlinks followed) first. An app whose real
/// location is in a trusted folder may be returned as [`AppLookup::One`] or
/// [`AppLookup::Many`]; when no trusted app matches, matches elsewhere come
/// back as [`AppLookup::Elsewhere`]; an app in a never-folder of `places`
/// is not returned, even when the never-folder is inside a trusted one.
///
/// Only a real `.app` bundle with a `CFBundleIdentifier` counts. Never
/// returned: Reflex itself (`dev.reflex.*`); a bundle inside another
/// bundle (helpers, nested uninstallers and updaters); an agent or
/// background-only app (`LSUIElement`, `LSBackgroundOnly`); and an app
/// whose name says it uninstalls or updates. The quarantine attribute is
/// not read (no safe std API).
///
/// The query and the names are folded as the generated routines' names
/// (lower case, punctuation a word break, bracketed and trailing
/// qualifiers such as "(Beta)" also taken off). Tiers, best first, and
/// only the best tier found is kept: a name equal to the query; every word
/// of the query in a name, in order; a name or one of its words starting
/// with the query, when the query has three letters or more. No typo is
/// matched. One
/// app gives [`AppLookup::One`]; several give [`AppLookup::Many`], ranked by
/// tier, then apps in `/Applications` first, then most recently used.
pub fn find_app_in(query: &str, index: &dyn AppIndex, places: &AppPlaces) -> AppLookup {
    let q = fold_name(query);
    if q.is_empty() {
        return AppLookup::None;
    }
    let q_words: Vec<&str> = q.split(' ').collect();

    // Every candidate, by its real path: scanned folders, then the index.
    let roots = places.trusted_roots();
    let mut paths: BTreeMap<PathBuf, Option<i64>> = BTreeMap::new();
    for dir in &places.trusted {
        for p in scan_dir(dir) {
            if let Ok(real) = fs::canonicalize(&p) {
                paths.entry(real).or_insert(None);
            }
        }
    }
    for found in index.application_bundles() {
        if let Ok(real) = fs::canonicalize(&found.path) {
            let e = paths.entry(real).or_insert(None);
            *e = (*e).max(found.last_used);
        }
    }

    struct Hit {
        trusted: bool,
        tier: u8,
        app: InstalledApp,
        in_applications: bool,
        last_used: Option<i64>,
    }
    let mut best: BTreeMap<String, Hit> = BTreeMap::new();
    for (path, last_used) in paths {
        // A never-folder wins, even inside a trusted one.
        if places.is_never(&path) {
            continue;
        }
        let trusted = in_trusted(&path, &roots);
        let Some(app) = read_app(&path) else {
            continue;
        };
        let (_, names) = name_variants(&app);
        let tier = if names.contains(&q) {
            0
        } else if names.iter().any(|n| in_order(&q_words, n)) {
            1
        } else if q.chars().count() >= 3
            && names
                .iter()
                .any(|n| n.starts_with(&q) || n.split(' ').any(|w| w.starts_with(&q)))
        {
            // The start of a name or of one of its words, three letters at
            // least (`cal` for Calendar). There is no typo tier: a typo
            // never stands in for a name here.
            2
        } else {
            continue;
        };
        let hit = Hit {
            trusted,
            tier,
            in_applications: path.starts_with("/Applications"),
            last_used,
            app,
        };
        let key = hit.app.bundle_id.to_lowercase();
        let better = best.get(&key).is_none_or(|old| rank(&hit) < rank(old));
        fn rank(h: &Hit) -> (bool, u8, bool, std::cmp::Reverse<Option<i64>>) {
            (
                !h.trusted,
                h.tier,
                !h.in_applications,
                std::cmp::Reverse(h.last_used),
            )
        }
        if better {
            best.insert(key, hit);
        }
    }
    // Trusted apps first: matches elsewhere count only when none is.
    let trusted = best.values().any(|h| h.trusted);
    let Some(top) = best
        .values()
        .filter(|h| h.trusted == trusted)
        .map(|h| h.tier)
        .min()
    else {
        return AppLookup::None;
    };
    let mut hits: Vec<Hit> = best
        .into_values()
        .filter(|h| h.trusted == trusted && h.tier == top)
        .collect();
    hits.sort_by(|a, b| {
        (
            !a.in_applications,
            std::cmp::Reverse(a.last_used),
            &a.app.name,
            &a.app.path,
        )
            .cmp(&(
                !b.in_applications,
                std::cmp::Reverse(b.last_used),
                &b.app.name,
                &b.app.path,
            ))
    });
    hits.truncate(MAX_LOOKUP_RESULTS);
    let mut apps: Vec<InstalledApp> = hits.into_iter().map(|h| h.app).collect();
    if !trusted {
        return if apps.is_empty() {
            AppLookup::None
        } else {
            AppLookup::Elsewhere(apps)
        };
    }
    match apps.len() {
        0 => AppLookup::None,
        1 => AppLookup::One(apps.remove(0)),
        _ => AppLookup::Many(apps),
    }
}

/// Every word of the query in the name, in order, as whole words.
fn in_order(query: &[&str], name: &str) -> bool {
    let mut words = name.split(' ');
    query.iter().all(|q| words.any(|w| w == *q))
}

/// `*.app` bundles directly in `dir` and one level down in plain folders.
fn scan_dir(dir: &Path) -> Vec<PathBuf> {
    let list = |d: &Path| -> Vec<PathBuf> {
        fs::read_dir(d)
            .map(|es| {
                es.filter_map(Result::ok)
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut out = Vec::new();
    for p in list(dir) {
        if is_app(&p) {
            out.push(p);
        } else {
            out.extend(list(&p).into_iter().filter(|q| is_app(q)));
        }
    }
    out
}

fn is_app(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("app"))
}

/// Extensions of bundles an app may not be nested in.
const BUNDLE_EXTENSIONS: [&str; 8] = [
    "app",
    "framework",
    "bundle",
    "xpc",
    "appex",
    "plugin",
    "systemextension",
    "kext",
];

/// Words in a name that mark an uninstaller or updater.
const MAINTENANCE_WORDS: [&str; 4] = ["uninstall", "uninstaller", "updater", "update"];

/// The app at `path`, when it is one the lookup may return.
pub(crate) fn read_app(path: &Path) -> Option<InstalledApp> {
    if !is_app(path) || !path.is_dir() {
        return None;
    }
    let nested = path.parent().is_some_and(|parent| {
        parent.ancestors().any(|a| {
            a.extension()
                .is_some_and(|e| BUNDLE_EXTENSIONS.iter().any(|b| e.eq_ignore_ascii_case(b)))
        })
    });
    if nested {
        return None;
    }
    let value = info_plist(path)?;
    let dict = value.as_dictionary()?;
    let text = |key: &str| {
        dict.get(key)
            .and_then(plist::Value::as_string)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let bundle_id = text("CFBundleIdentifier")?;
    if bundle_id.to_lowercase().starts_with("dev.reflex.") || agent_or_background(dict) {
        return None;
    }
    let name = text("CFBundleDisplayName")
        .or_else(|| text("CFBundleName"))
        .or_else(|| path.file_stem().map(|s| s.to_string_lossy().into_owned()))?;
    if fold_name(&name)
        .split(' ')
        .any(|w| MAINTENANCE_WORDS.contains(&w))
    {
        return None;
    }
    Some(InstalledApp {
        name,
        bundle_id,
        path: path.to_owned(),
    })
}

/// The `Info.plist` of the bundle at `path`, when it can be read.
fn info_plist(path: &Path) -> Option<plist::Value> {
    plist::Value::from_file(path.join("Contents").join("Info.plist")).ok()
}

/// An agent or background-only app: `LSUIElement` or `LSBackgroundOnly`
/// set (a boolean, the integer 1, or the strings "1", "YES", "true").
/// Such an app has no Dock icon and no window to open or quit.
fn agent_or_background(dict: &plist::Dictionary) -> bool {
    let truthy = |key: &str| match dict.get(key) {
        Some(plist::Value::Boolean(b)) => *b,
        Some(plist::Value::Integer(i)) => i.as_signed() == Some(1),
        Some(plist::Value::String(s)) => {
            matches!(s.trim().to_lowercase().as_str(), "1" | "yes" | "true")
        }
        _ => false,
    };
    truthy("LSUIElement") || truthy("LSBackgroundOnly")
}

/// Whether the bundle at `path` is an agent or background-only app (see
/// [`agent_or_background`]). A bundle whose `Info.plist` cannot be read is
/// not one: the caller's own list stands.
pub(crate) fn is_agent_bundle(path: &Path) -> bool {
    info_plist(path)
        .as_ref()
        .and_then(plist::Value::as_dictionary)
        .is_some_and(agent_or_background)
}

/// What [`SqliteStore::add_found_app`](crate::SqliteStore::add_found_app)
/// did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FoundAppAdded {
    /// The app is in the catalogue; this routine opens it.
    Opens(reflex_types::RoutineId),
    /// The app is in the catalogue, but no routine opens it (every name
    /// taken, or a name that cannot be used).
    NoRoutine,
    /// Not added, and why: the bundle is not in a trusted folder, cannot be
    /// read, no longer has the bundle id it was found with, or its bundle
    /// id already belongs to another copy in the catalogue.
    Refused(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mdfind_lines_parse_with_and_without_a_date() {
        let out = parse_mdfind_output(
            "/Applications/A B.app   kMDItemLastUsedDate = 1970-01-02 00:00:01 +0000\n\
             /Applications/C.app   kMDItemLastUsedDate = (null)\n\
             /Applications/D.app\n",
        );
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].path, PathBuf::from("/Applications/A B.app"));
        assert_eq!(out[0].last_used, Some(86_401));
        assert_eq!(out[1].last_used, None);
        assert_eq!(out[2].path, PathBuf::from("/Applications/D.app"));
        assert_eq!(parse_date("2026-12-16 02:40:53 +0100"), Some(1_797_385_253));
    }

    #[test]
    fn the_spotlight_arguments_are_fixed() {
        assert_eq!(SpotlightIndex::PROGRAM, "/usr/bin/mdfind");
        assert!(SpotlightIndex::ARGS
            .iter()
            .all(|a| !a.contains('$') && !a.contains(';')));
    }
}
