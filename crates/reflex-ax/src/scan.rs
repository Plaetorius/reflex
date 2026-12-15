//! URL scheme scan: which URL schemes each installed app registers, read
//! from the `CFBundleURLTypes` of its `Info.plist`.
//!
//! The paths and parameters a scheme accepts are not in the plist; this
//! only learns the scheme names. The scan reads files and nothing else: it
//! does not write to the store, that is the caller's job.

use std::fs;
use std::path::{Path, PathBuf};

/// The URL schemes one app bundle registers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppSchemes {
    /// `CFBundleIdentifier`, for example `com.tinyspeck.slackmacgap`.
    pub bundle_id: String,
    /// Display name: `CFBundleDisplayName`, else `CFBundleName`, else the
    /// bundle's file name without `.app`.
    pub name: String,
    /// Path of the `.app` bundle.
    pub path: PathBuf,
    /// Every `CFBundleURLSchemes` entry under `CFBundleURLTypes`, trimmed,
    /// lowercased and deduplicated, in plist order. Empty when the app
    /// registers none.
    pub schemes: Vec<String>,
}

/// A bundle the scan could not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedBundle {
    /// Path of the `.app` bundle.
    pub path: PathBuf,
    /// Why it was skipped.
    pub reason: String,
}

/// The result of [`scan_url_schemes`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanReport {
    /// Every readable bundle, sorted by path. Bundles with no URL types are
    /// included with an empty scheme list.
    pub apps: Vec<AppSchemes>,
    /// Bundles that were unreadable or malformed, sorted by path.
    pub skipped: Vec<SkippedBundle>,
}

/// Scans every `*.app` directly under `dir`, and every `*.app` one level
/// down in a plain subfolder (such as `/Applications/Utilities`), reading
/// `Contents/Info.plist` (XML or binary).
///
/// A bundle whose plist is missing, unparsable, not a dictionary, or has no
/// `CFBundleIdentifier` goes to [`ScanReport::skipped`]. The scan never
/// panics on bad input and does not descend into `.app` bundles. An
/// unreadable `dir` gives an empty report.
pub fn scan_url_schemes(dir: &Path) -> ScanReport {
    let mut bundles = Vec::new();
    for entry in list_dirs(dir) {
        if is_app(&entry) {
            bundles.push(entry);
        } else {
            bundles.extend(list_dirs(&entry).into_iter().filter(|p| is_app(p)));
        }
    }
    bundles.sort();
    let mut report = ScanReport::default();
    for path in bundles {
        match read_bundle(&path) {
            Ok(app) => report.apps.push(app),
            Err(reason) => report.skipped.push(SkippedBundle { path, reason }),
        }
    }
    report
}

/// Subdirectories of `dir`. Unreadable entries are left out.
fn list_dirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect()
}

fn is_app(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("app"))
}

fn read_bundle(path: &Path) -> Result<AppSchemes, String> {
    let plist_path = path.join("Contents").join("Info.plist");
    let value = plist::Value::from_file(&plist_path)
        .map_err(|e| format!("cannot read {}: {e}", plist_path.display()))?;
    let dict = value
        .as_dictionary()
        .ok_or_else(|| "Info.plist is not a dictionary".to_owned())?;
    let text = |key: &str| {
        dict.get(key)
            .and_then(plist::Value::as_string)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let bundle_id = text("CFBundleIdentifier")
        .ok_or_else(|| "Info.plist has no CFBundleIdentifier".to_owned())?;
    let name = text("CFBundleDisplayName")
        .or_else(|| text("CFBundleName"))
        .unwrap_or_else(|| {
            path.file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        });
    let mut schemes: Vec<String> = Vec::new();
    let types = dict
        .get("CFBundleURLTypes")
        .and_then(plist::Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    for url_type in types {
        let listed = url_type
            .as_dictionary()
            .and_then(|d| d.get("CFBundleURLSchemes"))
            .and_then(plist::Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        for scheme in listed.iter().filter_map(plist::Value::as_string) {
            let scheme = scheme.trim().to_lowercase();
            if !scheme.is_empty() && !schemes.contains(&scheme) {
                schemes.push(scheme);
            }
        }
    }
    Ok(AppSchemes {
        bundle_id,
        name,
        path: path.to_owned(),
        schemes,
    })
}
